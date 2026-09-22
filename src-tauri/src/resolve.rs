//! ジョブの値を基本ソースに適用し、解決済みプロンプトを作る (SPEC §6.3)。

use crate::error::{AppError, Result};
use crate::model::*;
use crate::settings::Settings;
use crate::util;
use rand::Rng;
use serde_json::Value;
use std::collections::BTreeMap;

/// 実行前検証 (SPEC §5.4)。
///
/// ここで弾いたものは `validation` 失敗として確定させ、ComfyUI へは投入しない。
/// パス誤記のジョブを無意味にリトライしないための境界線。
pub fn validate(tpl: &JobTemplate, values: &ParamValues) -> Result<()> {
    let mut problems: Vec<String> = Vec::new();

    let broken = crate::template::broken_pointers(tpl);
    if !broken.is_empty() {
        problems.push(format!(
            "基本ソース内に存在しない JSON Pointer があります: {}",
            broken.join(", ")
        ));
    }

    for p in &tpl.parameters {
        let raw = values.get(&p.id).or(p.default.as_ref());

        let missing = match raw {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.trim().is_empty(),
            _ => false,
        };
        if missing {
            if p.required {
                problems.push(format!("`{}` が未入力です", p.label));
            }
            continue;
        }
        let raw = raw.unwrap();

        match p.ty {
            ParamType::Int | ParamType::Float => match as_f64(raw) {
                None => problems.push(format!("`{}` は数値である必要があります", p.label)),
                Some(n) => {
                    if let Some(min) = p.options.min {
                        if n < min {
                            problems
                                .push(format!("`{}` は {min} 以上である必要があります", p.label));
                        }
                    }
                    if let Some(max) = p.options.max {
                        if n > max {
                            problems
                                .push(format!("`{}` は {max} 以下である必要があります", p.label));
                        }
                    }
                }
            },
            ParamType::Enum => {
                if let Some(choices) = &p.options.choices {
                    let s = util::value_to_display(raw);
                    if !choices.iter().any(|c| c == &s) {
                        problems.push(format!("`{}` の値 `{s}` は選択肢にありません", p.label));
                    }
                }
            }
            ParamType::FilePath | ParamType::DirPath | ParamType::ComfyInputFile => {
                let path = util::value_to_display(raw);
                let must_exist = p
                    .options
                    .must_exist
                    .unwrap_or(matches!(p.ty, ParamType::ComfyInputFile));
                if must_exist {
                    let pb = std::path::Path::new(&path);
                    let ok = if p.ty == ParamType::DirPath {
                        pb.is_dir()
                    } else {
                        pb.is_file()
                    };
                    if !ok {
                        problems.push(format!("`{}` のパスが存在しません: {path}", p.label));
                    }
                }
                if let Some(exts) = &p.options.extensions {
                    if !exts.is_empty() && p.ty != ParamType::DirPath {
                        let actual = util::extension_of(&path);
                        let ok = actual
                            .as_deref()
                            .map(|a| {
                                exts.iter()
                                    .any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(a))
                            })
                            .unwrap_or(false);
                        if !ok {
                            problems.push(format!(
                                "`{}` の拡張子が許可されていません（許可: {}）",
                                p.label,
                                exts.join(", ")
                            ));
                        }
                    }
                }
            }
            ParamType::String | ParamType::Text => {
                if let Some(maxlen) = p.options.max_length {
                    let s = util::value_to_display(raw);
                    if s.chars().count() > maxlen {
                        problems.push(format!("`{}` は {maxlen} 文字以内にしてください", p.label));
                    }
                }
            }
            _ => {}
        }
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(AppError::Input(problems.join("\n")))
    }
}

/// `comfyInputFile` 型のパラメータと、その現在のローカルパスを列挙する。
/// 呼び出し側（runner）がアップロードを行い、`uploads` として渡し返す。
pub fn pending_uploads(tpl: &JobTemplate, values: &ParamValues) -> Vec<(String, String)> {
    tpl.parameters
        .iter()
        .filter(|p| p.ty == ParamType::ComfyInputFile)
        .filter_map(|p| {
            let raw = values.get(&p.id).or(p.default.as_ref())?;
            let path = util::value_to_display(raw);
            if path.trim().is_empty() {
                None
            } else {
                Some((p.id.clone(), path))
            }
        })
        .collect()
}

/// 基本ソースに値を適用して解決済みプロンプトを作る。
///
/// `uploads` は `comfyInputFile` パラメータ ID → ComfyUI 側のファイル名。
/// 戻り値は (解決済みプロンプト, 実際に確定した値) で、後者は `random` seed の
/// 確定値などを含み、ジョブの `param_values` へ書き戻して再現性を担保する。
pub fn resolve(
    tpl: &JobTemplate,
    values: &ParamValues,
    settings: &Settings,
    uploads: &BTreeMap<String, String>,
) -> Result<(Value, ParamValues)> {
    let mut prompt = tpl.source.clone();
    let mut effective: ParamValues = values.clone();

    for p in &tpl.parameters {
        let raw = match values.get(&p.id).or(p.default.as_ref()) {
            Some(v) if !is_blank(v) => v.clone(),
            _ => {
                if p.required {
                    return Err(AppError::Input(format!("`{}` が未入力です", p.label)));
                }
                // 未入力かつ任意なら基本ソースの値をそのまま使う
                continue;
            }
        };

        let resolved = match p.ty {
            ParamType::Seed => {
                let n = resolve_seed(&raw, &p.options);
                // 確定したシードを書き戻す（SPEC §5.2 の再現性）
                effective.insert(
                    p.id.clone(),
                    serde_json::to_value(SeedValue {
                        mode: SeedMode::Fixed,
                        value: Some(n),
                    })?,
                );
                Value::from(n)
            }
            ParamType::Int => Value::from(
                as_f64(&raw)
                    .ok_or_else(|| AppError::Input(format!("`{}` が数値ではありません", p.label)))?
                    .round() as i64,
            ),
            ParamType::Float => {
                Value::from(as_f64(&raw).ok_or_else(|| {
                    AppError::Input(format!("`{}` が数値ではありません", p.label))
                })?)
            }
            ParamType::Bool => Value::from(as_bool(&raw)),
            ParamType::Color => color_value(&util::value_to_display(&raw), p.options.format)?,
            ParamType::FilePath | ParamType::DirPath => {
                let s = util::value_to_display(&raw);
                Value::from(if settings.paths.normalize_separator {
                    util::normalize_separator(&s)
                } else {
                    s
                })
            }
            ParamType::ComfyInputFile => {
                let name = uploads.get(&p.id).cloned().ok_or_else(|| {
                    AppError::Input(format!("`{}` のアップロードが完了していません", p.label))
                })?;
                Value::from(name)
            }
            ParamType::String | ParamType::Text | ParamType::Enum => {
                Value::from(util::value_to_display(&raw))
            }
        };

        util::set_by_pointer(&mut prompt, &p.pointer, resolved).map_err(AppError::Input)?;
    }

    Ok((prompt, effective))
}

/// 2^53-1。JSON を経由して JavaScript 側でも誤差なく扱える整数の上限。
///
/// ComfyUI は `/object_info` で seed の上限に u64 最大値 (1.8e19) を申告してくるが、
/// そのまま使うと UI 表示や JSON 往復で値がずれるため、ここで頭打ちにする。
const MAX_SAFE_SEED: f64 = 9_007_199_254_740_991.0;

/// `seed` 値を具体的な整数に解決する (SPEC §5.2)。
fn resolve_seed(raw: &Value, options: &ParamOptions) -> i64 {
    let spec = parse_seed_value(raw);
    match spec.mode {
        SeedMode::Fixed => spec.value.unwrap_or(0),
        // increment / decrement はバッチ生成時に具体値へ展開済みの想定。
        // 単体実行でこのモードが残っていた場合は基準値をそのまま使う。
        SeedMode::Increment | SeedMode::Decrement => spec.value.unwrap_or(0),
        SeedMode::Random => roll_seed(options),
    }
}

/// 指定範囲から乱数シードを 1 つ引く。
pub fn roll_seed(options: &ParamOptions) -> i64 {
    let a = options.min.unwrap_or(0.0).clamp(0.0, MAX_SAFE_SEED) as i64;
    let b = options
        .max
        .unwrap_or(MAX_SAFE_SEED)
        .clamp(0.0, MAX_SAFE_SEED) as i64;
    let (lo, hi) = (a.min(b), a.max(b));
    if lo >= hi {
        lo
    } else {
        rand::thread_rng().gen_range(lo..=hi)
    }
}

/// `random` 指定の seed パラメータを具体値に確定させる。
///
/// ジョブを N 個に複製するとき、各コピーへ別々のシードを配るために使う。
/// こうしておくと 1 ジョブ 1 実行のまま冪等性が保たれ、リトライしても
/// 同じシードで再試行される (SPEC §6.4)。
pub fn reroll_random_seeds(tpl: &JobTemplate, values: &mut ParamValues) -> usize {
    let mut rolled = 0;
    for p in &tpl.parameters {
        if p.ty != ParamType::Seed {
            continue;
        }
        let raw = values
            .get(&p.id)
            .or(p.default.as_ref())
            .cloned()
            .unwrap_or(Value::Null);
        if parse_seed_value(&raw).mode != SeedMode::Random {
            continue;
        }
        let n = roll_seed(&p.options);
        values.insert(
            p.id.clone(),
            serde_json::json!({ "mode": "fixed", "value": n }),
        );
        rolled += 1;
    }
    rolled
}

/// seed 値は `{"mode":"fixed","value":123}` の形を基本とするが、
/// 手書きの JSON や旧データを考慮して素の数値も受け付ける。
pub fn parse_seed_value(raw: &Value) -> SeedValue {
    if let Some(n) = raw.as_i64() {
        return SeedValue {
            mode: SeedMode::Fixed,
            value: Some(n),
        };
    }
    if let Some(s) = raw.as_str() {
        if let Ok(n) = s.trim().parse::<i64>() {
            return SeedValue {
                mode: SeedMode::Fixed,
                value: Some(n),
            };
        }
    }
    serde_json::from_value(raw.clone()).unwrap_or_default()
}

fn color_value(text: &str, format: Option<ColorFormat>) -> Result<Value> {
    let (r, g, b) = parse_hex_color(text)
        .ok_or_else(|| AppError::Input(format!("色として解釈できません: {text}")))?;
    Ok(match format.unwrap_or_default() {
        ColorFormat::Hex => Value::from(format!("#{r:02X}{g:02X}{b:02X}")),
        ColorFormat::HexNoHash => Value::from(format!("{r:02X}{g:02X}{b:02X}")),
        ColorFormat::RgbTuple => Value::from(vec![r as i64, g as i64, b as i64]),
    })
}

fn parse_hex_color(text: &str) -> Option<(u8, u8, u8)> {
    let t = text.trim().trim_start_matches('#');
    match t.len() {
        3 => {
            let d = |i: usize| u8::from_str_radix(&t[i..i + 1].repeat(2), 16).ok();
            Some((d(0)?, d(1)?, d(2)?))
        }
        6 | 8 => {
            let d = |i: usize| u8::from_str_radix(&t[i..i + 2], 16).ok();
            Some((d(0)?, d(2)?, d(4)?))
        }
        _ => None,
    }
}

fn is_blank(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        _ => false,
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn as_bool(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_color_forms() {
        assert_eq!(parse_hex_color("#ff8800"), Some((255, 136, 0)));
        assert_eq!(parse_hex_color("f80"), Some((255, 136, 0)));
        assert_eq!(parse_hex_color("nope"), None);
    }

    #[test]
    fn seed_accepts_bare_number() {
        let v = parse_seed_value(&Value::from(42));
        assert!(matches!(v.mode, SeedMode::Fixed));
        assert_eq!(v.value, Some(42));
    }

    #[test]
    fn seed_defaults_to_random() {
        let v = parse_seed_value(&Value::Null);
        assert!(matches!(v.mode, SeedMode::Random));
    }

    fn seed_template() -> JobTemplate {
        JobTemplate {
            format_version: 1,
            id: "t".into(),
            name: "t".into(),
            description: None,
            created_at: String::new(),
            updated_at: String::new(),
            source: serde_json::json!({"1": {"inputs": {"seed": 0}}}),
            parameters: vec![ParamDef {
                id: "p1".into(),
                pointer: "/1/inputs/seed".into(),
                label: "seed".into(),
                ty: ParamType::Seed,
                required: true,
                default: Some(serde_json::json!({"mode": "random"})),
                group: None,
                order: 0,
                pinned: true,
                options: ParamOptions::default(),
            }],
            defaults: TemplateDefaults::default(),
        }
    }

    #[test]
    fn reroll_fixes_random_seeds_to_distinct_values() {
        let tpl = seed_template();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..20 {
            let mut values = ParamValues::new();
            assert_eq!(reroll_random_seeds(&tpl, &mut values), 1);
            let v = &values["p1"];
            assert_eq!(v["mode"], "fixed");
            seen.insert(v["value"].as_i64().unwrap());
        }
        // 同じ値ばかり引く実装になっていないこと
        assert!(seen.len() > 15, "抽選が偏っています: {} 種類", seen.len());
    }

    #[test]
    fn reroll_leaves_fixed_seeds_alone() {
        let tpl = seed_template();
        let mut values = ParamValues::new();
        values.insert(
            "p1".into(),
            serde_json::json!({"mode": "fixed", "value": 7}),
        );
        assert_eq!(reroll_random_seeds(&tpl, &mut values), 0);
        assert_eq!(values["p1"]["value"], 7);
    }

    /// ComfyUI が申告する u64 上限をそのまま使うと JSON 往復で値がずれる。
    #[test]
    fn random_seed_stays_within_js_safe_range() {
        let options = ParamOptions {
            min: Some(0.0),
            max: Some(18_446_744_073_709_551_615.0),
            ..Default::default()
        };
        let raw = serde_json::json!({ "mode": "random" });
        for _ in 0..100 {
            let n = resolve_seed(&raw, &options);
            assert!(
                (0..=9_007_199_254_740_991).contains(&n),
                "out of range: {n}"
            );
        }
    }

    #[test]
    fn pointer_must_exist() {
        let mut root = serde_json::json!({"1": {"inputs": {"seed": 0}}});
        assert!(util::set_by_pointer(&mut root, "/1/inputs/seed", Value::from(7)).is_ok());
        assert_eq!(root["1"]["inputs"]["seed"], 7);
        assert!(util::set_by_pointer(&mut root, "/9/inputs/x", Value::from(1)).is_err());
    }
}
