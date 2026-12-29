//! バッチ生成 (SPEC §9)。テンプレート × パラメータの直積でジョブを一括生成する。

use crate::error::{AppError, Result};
use crate::model::*;
use crate::util;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AxisSource {
    /// 手入力リスト
    List { values: Vec<Value> },
    /// 数値範囲
    NumberRange { start: f64, end: f64, step: f64 },
    /// フォルダ走査
    FolderScan {
        dir: String,
        #[serde(default)]
        pattern: Option<String>,
        #[serde(default)]
        recursive: bool,
    },
    /// 乱数シード
    RandomSeed {
        count: usize,
        #[serde(default)]
        min: Option<i64>,
        #[serde(default)]
        max: Option<i64>,
    },
    /// 連番シード
    SequentialSeed {
        base: i64,
        count: usize,
        #[serde(default)]
        step: Option<i64>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchAxis {
    pub parameter_id: String,
    pub source: AxisSource,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchRequest {
    pub template_id: String,
    #[serde(default)]
    pub base_values: ParamValues,
    #[serde(default)]
    pub axes: Vec<BatchAxis>,
    /// 例: `{template} #{index:04d} {p-0001.stem}`
    #[serde(default)]
    pub name_pattern: Option<String>,
    #[serde(default)]
    pub max_retry: Option<i64>,
    #[serde(default)]
    pub priority: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AxisPreview {
    pub parameter_id: String,
    pub label: String,
    pub count: usize,
    /// 先頭いくつかの値（確認用）
    pub samples: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchPreview {
    pub total: usize,
    pub axes: Vec<AxisPreview>,
    /// 生成されるジョブのうち先頭 20 件
    pub rows: Vec<BatchPreviewRow>,
    pub limit: usize,
    pub exceeds_limit: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchPreviewRow {
    pub index: usize,
    pub name: String,
    pub values: ParamValues,
}

pub const DEFAULT_NAME_PATTERN: &str = "{template} {suffix}";
const PREVIEW_ROWS: usize = 20;

/// 各軸の値リストを展開する。
pub fn expand_axis(source: &AxisSource) -> Result<Vec<Value>> {
    Ok(match source {
        AxisSource::List { values } => values.clone(),

        AxisSource::NumberRange { start, end, step } => {
            let step = if *step == 0.0 { 1.0 } else { step.abs() };
            let (lo, hi) = if start <= end {
                (*start, *end)
            } else {
                (*end, *start)
            };
            // 浮動小数の累積誤差を避けるため回数を先に決める
            let count = (((hi - lo) / step).floor() as i64).max(0) as usize + 1;
            if count > 100_000 {
                return Err(AppError::Input(
                    "数値範囲から生成される値が多すぎます。step を大きくしてください。".into(),
                ));
            }
            let descending = start > end;
            let mut out: Vec<Value> = (0..count)
                .map(|i| {
                    let v = lo + step * i as f64;
                    round_to(v, 6)
                })
                .map(number_value)
                .collect();
            if descending {
                out.reverse();
            }
            out
        }

        AxisSource::FolderScan {
            dir,
            pattern,
            recursive,
        } => scan_folder(dir, pattern.as_deref(), *recursive)?
            .into_iter()
            .map(Value::from)
            .collect(),

        AxisSource::RandomSeed { count, min, max } => {
            use rand::Rng;
            let lo = min.unwrap_or(0);
            let hi = max.unwrap_or(9_007_199_254_740_991);
            let (lo, hi) = (lo.min(hi), lo.max(hi));
            let mut rng = rand::thread_rng();
            (0..*count)
                .map(|_| {
                    let n = if lo >= hi { lo } else { rng.gen_range(lo..=hi) };
                    seed_value(n)
                })
                .collect()
        }

        AxisSource::SequentialSeed { base, count, step } => {
            let step = step.unwrap_or(1);
            (0..*count)
                .map(|i| seed_value(base.saturating_add(step.saturating_mul(i as i64))))
                .collect()
        }
    })
}

fn seed_value(n: i64) -> Value {
    serde_json::json!({ "mode": "fixed", "value": n })
}

fn number_value(v: f64) -> Value {
    if (v.fract()).abs() < f64::EPSILON {
        Value::from(v as i64)
    } else {
        Value::from(v)
    }
}

fn round_to(v: f64, digits: u32) -> f64 {
    let f = 10f64.powi(digits as i32);
    (v * f).round() / f
}

/// フォルダを走査してファイルの絶対パスを返す。
pub fn scan_folder(dir: &str, pattern: Option<&str>, recursive: bool) -> Result<Vec<String>> {
    let root = Path::new(dir);
    if !root.is_dir() {
        return Err(AppError::Input(format!("フォルダが存在しません: {dir}")));
    }
    let matcher = match pattern.map(|p| p.trim()).filter(|p| !p.is_empty()) {
        Some(p) => Some(
            globset::GlobBuilder::new(p)
                .case_insensitive(true)
                .literal_separator(false)
                .build()
                .map_err(|e| AppError::Input(format!("パターン `{p}` が不正です: {e}")))?
                .compile_matcher(),
        ),
        None => None,
    };

    let depth = if recursive { usize::MAX } else { 1 };
    let mut out: Vec<String> = walkdir::WalkDir::new(root)
        .max_depth(depth)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter(|e| match &matcher {
            None => true,
            Some(m) => e
                .file_name()
                .to_str()
                .map(|n| m.is_match(n))
                .unwrap_or(false),
        })
        .map(|e| e.path().to_string_lossy().to_string())
        .collect();

    out.sort();
    Ok(out)
}

/// 直積を展開し、各ジョブのパラメータ値を作る。
pub fn build_value_sets(
    req: &BatchRequest,
    tpl: &JobTemplate,
) -> Result<(Vec<ParamValues>, Vec<AxisPreview>)> {
    let mut expanded: Vec<(String, Vec<Value>)> = Vec::new();
    let mut previews: Vec<AxisPreview> = Vec::new();

    for axis in &req.axes {
        let values = expand_axis(&axis.source)?;
        let label = tpl
            .parameters
            .iter()
            .find(|p| p.id == axis.parameter_id)
            .map(|p| p.label.clone())
            .unwrap_or_else(|| axis.parameter_id.clone());

        if values.is_empty() {
            return Err(AppError::Input(format!(
                "軸 `{label}` から値が 1 つも生成されませんでした"
            )));
        }
        previews.push(AxisPreview {
            parameter_id: axis.parameter_id.clone(),
            label,
            count: values.len(),
            samples: values.iter().take(5).cloned().collect(),
        });
        expanded.push((axis.parameter_id.clone(), values));
    }

    // 直積
    let mut sets: Vec<ParamValues> = vec![req.base_values.clone()];
    for (param_id, values) in &expanded {
        let mut next = Vec::with_capacity(sets.len() * values.len());
        for base in &sets {
            for v in values {
                let mut m = base.clone();
                m.insert(param_id.clone(), v.clone());
                next.push(m);
            }
        }
        sets = next;
        if sets.len() > 1_000_000 {
            return Err(AppError::Input(
                "組み合わせが多すぎます。軸の数か値の数を減らしてください。".into(),
            ));
        }
    }

    Ok((sets, previews))
}

pub fn preview(req: &BatchRequest, tpl: &JobTemplate, limit: usize) -> Result<BatchPreview> {
    let (sets, axes) = build_value_sets(req, tpl)?;
    let pattern = req.name_pattern.as_deref().unwrap_or(DEFAULT_NAME_PATTERN);

    let rows = job_names(pattern, tpl, &req.axes, &sets, PREVIEW_ROWS)
        .into_iter()
        .zip(&sets)
        .enumerate()
        .map(|(i, (name, values))| BatchPreviewRow {
            index: i + 1,
            name,
            values: values.clone(),
        })
        .collect();

    Ok(BatchPreview {
        total: sets.len(),
        axes,
        rows,
        limit,
        exceeds_limit: sets.len() > limit,
    })
}

/// `{suffix}` に使うパラメータ。優先する順の組で返す (SPEC §9.2)。
///
/// ジョブを見分けるための名前なので、ジョブごとに変わる軸を優先する。
/// フォルダは出力先のように共通のことが多く、ファイルが無いときだけ使う。
fn suffix_groups<'a>(tpl: &'a JobTemplate, axes: &[BatchAxis]) -> Vec<Vec<&'a ParamDef>> {
    let mut params: Vec<&ParamDef> = tpl.parameters.iter().collect();
    params.sort_by_key(|p| p.order);
    let is_axis = |p: &ParamDef| axes.iter().any(|a| a.parameter_id == p.id);
    let is_file = |p: &ParamDef| matches!(p.ty, ParamType::FilePath | ParamType::ComfyInputFile);
    let is_dir = |p: &ParamDef| p.ty == ParamType::DirPath;
    let pick = |f: &dyn Fn(&ParamDef) -> bool| params.iter().copied().filter(|p| f(p)).collect();
    vec![
        pick(&|p| is_axis(p) && is_file(p)),
        pick(&|p| is_axis(p) && is_dir(p)),
        pick(&is_file),
        pick(&is_dir),
    ]
}

/// パスのファイル名を ` + ` でつないだもの。パスの値が 1 つも無ければ `None`。
fn path_suffix(groups: &[Vec<&ParamDef>], values: &ParamValues) -> Option<String> {
    groups.iter().find_map(|group| {
        let names: Vec<String> = group
            .iter()
            .filter_map(|p| values.get(&p.id).or(p.default.as_ref())?.as_str())
            .map(|v| {
                util::sanitize_file_name(&util::file_name(v.trim().trim_end_matches(['/', '\\'])))
            })
            .filter(|n| !n.is_empty())
            .collect();
        (!names.is_empty()).then(|| names.join(" + "))
    })
}

/// 先頭 `limit` 件の名前を決める。
///
/// `{suffix}` をファイル名にすると、シードなど他の軸だけが違うジョブが同じ名前に
/// なるので、その場合だけ番号を足す。重なりは `limit` より後ろも含めて調べる。
fn job_names(
    pattern: &str,
    tpl: &JobTemplate,
    axes: &[BatchAxis],
    sets: &[ParamValues],
    limit: usize,
) -> Vec<String> {
    let groups = suffix_groups(tpl, axes);
    let plain = |i: usize, values: &ParamValues| {
        let suffix = path_suffix(&groups, values);
        let name = format_name(
            pattern,
            tpl,
            values,
            i + 1,
            suffix.as_deref().unwrap_or(&format!("#{:04}", i + 1)),
        );
        (name, suffix)
    };
    if !pattern.contains("{suffix}") {
        let named = sets.iter().take(limit).enumerate();
        return named.map(|(i, v)| plain(i, v).0).collect();
    }

    let mut total: HashMap<String, usize> = HashMap::new();
    for (i, values) in sets.iter().enumerate() {
        *total.entry(plain(i, values).0).or_default() += 1;
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    sets.iter()
        .take(limit)
        .enumerate()
        .map(|(i, values)| match plain(i, values) {
            (name, Some(suffix)) if total[&name] > 1 => {
                let n = seen.entry(name).or_default();
                *n += 1;
                format_name(pattern, tpl, values, i + 1, &format!("{suffix} #{n:02}"))
            }
            (name, _) => name,
        })
        .collect()
}

/// 命名規則を展開する (SPEC §9.2)。
///
/// 使えるプレースホルダ:
/// - `{template}` テンプレート名
/// - `{suffix}` パス値のファイル名。無ければ `#0001` 形式の連番。呼び出し側が決めて渡す
/// - `{index}` / `{index:04d}` 1 始まりの連番
/// - `{date}` 生成日 (YYYY-MM-DD)
/// - `{<パラメータID>}` その値
/// - `{<パラメータID>.stem}` / `.basename` パス値のファイル名部分
fn format_name(
    pattern: &str,
    tpl: &JobTemplate,
    values: &ParamValues,
    index: usize,
    suffix: &str,
) -> String {
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut rest = pattern;

    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        let token = &after[..end];
        if token == "suffix" {
            out.push_str(suffix);
        } else {
            out.push_str(&expand_token(token, tpl, values, index));
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);

    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        format!("{} #{index}", tpl.name)
    } else {
        trimmed
    }
}

fn expand_token(token: &str, tpl: &JobTemplate, values: &ParamValues, index: usize) -> String {
    let (name, spec) = match token.split_once(':') {
        Some((n, s)) => (n, Some(s)),
        None => (token, None),
    };

    match name {
        "template" => return tpl.name.clone(),
        "date" => return chrono::Local::now().format("%Y-%m-%d").to_string(),
        "index" => {
            // `04d` のようなゼロ埋め指定に対応する
            if let Some(spec) = spec {
                let digits = spec
                    .trim_start_matches('0')
                    .trim_end_matches('d')
                    .parse::<usize>()
                    .ok()
                    .or_else(|| {
                        spec.trim_end_matches('d')
                            .trim_start_matches('0')
                            .parse::<usize>()
                            .ok()
                    });
                let width = match (spec.starts_with('0'), digits) {
                    (true, Some(w)) => w,
                    _ => spec
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .parse::<usize>()
                        .unwrap_or(0),
                };
                return format!("{index:0width$}");
            }
            return index.to_string();
        }
        _ => {}
    }

    // パラメータ ID（`.stem` / `.basename` サフィックス付き）
    let (param_id, accessor) = match name.rsplit_once('.') {
        Some((p, acc)) if matches!(acc, "stem" | "basename" | "name") => (p, Some(acc)),
        _ => (name, None),
    };

    let raw = values
        .get(param_id)
        .cloned()
        .or_else(|| {
            tpl.parameters
                .iter()
                .find(|p| p.id == param_id)
                .and_then(|p| p.default.clone())
        })
        .unwrap_or(Value::Null);

    // seed は {"mode":"fixed","value":N} の形なので値だけ取り出す
    let text = match raw.get("value").and_then(|v| v.as_i64()) {
        Some(n) if raw.get("mode").is_some() => n.to_string(),
        _ => util::value_to_display(&raw),
    };

    let text = match accessor {
        Some("stem") => util::file_stem(&text),
        Some("basename") | Some("name") => util::file_name(&text),
        _ => text,
    };

    util::sanitize_file_name(&text)
}

/// プレビューで確定した内容から実際のジョブを組み立てる。
pub fn build_jobs(
    req: &BatchRequest,
    tpl: &JobTemplate,
    default_max_retry: i64,
) -> Result<Vec<Job>> {
    let (sets, _) = build_value_sets(req, tpl)?;
    let pattern = req.name_pattern.as_deref().unwrap_or(DEFAULT_NAME_PATTERN);
    let now = util::now_iso();

    let max_retry = req
        .max_retry
        .or(tpl.defaults.max_retry)
        .unwrap_or(default_max_retry);

    let names = job_names(pattern, tpl, &req.axes, &sets, sets.len());

    Ok(sets
        .into_iter()
        .zip(names)
        .map(|(values, name)| Job {
            id: util::new_id(),
            name,
            template_id: tpl.id.clone(),
            template_name: tpl.name.clone(),
            param_values: values,
            resolved_values: None,
            resolved_prompt: None,
            state: JobState::Pending,
            result: None,
            failure_kind: None,
            prompt_id: None,
            client_id: None,
            attempt: 0,
            max_retry,
            priority: req.priority.unwrap_or(0),
            error_message: None,
            outputs: None,
            created_at: now.clone(),
            updated_at: now.clone(),
            started_at: None,
            finished_at: None,
            duration_ms: None,
            deleted_at: None,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tpl() -> JobTemplate {
        JobTemplate {
            format_version: 1,
            id: "t1".into(),
            name: "MyFlow".into(),
            description: None,
            created_at: "2026-01-01T00:00:00+09:00".into(),
            updated_at: "2026-01-01T00:00:00+09:00".into(),
            source: serde_json::json!({}),
            parameters: vec![],
            defaults: TemplateDefaults::default(),
        }
    }

    #[test]
    fn number_range_is_inclusive_and_stable() {
        let v = expand_axis(&AxisSource::NumberRange {
            start: 1.0,
            end: 2.0,
            step: 0.25,
        })
        .unwrap();
        assert_eq!(v.len(), 5);
        assert_eq!(v.last().unwrap().as_f64().unwrap(), 2.0);
    }

    #[test]
    fn descending_range_reverses() {
        let v = expand_axis(&AxisSource::NumberRange {
            start: 3.0,
            end: 1.0,
            step: 1.0,
        })
        .unwrap();
        assert_eq!(v.first().unwrap().as_i64(), Some(3));
        assert_eq!(v.last().unwrap().as_i64(), Some(1));
    }

    #[test]
    fn sequential_seed_steps() {
        let v = expand_axis(&AxisSource::SequentialSeed {
            base: 100,
            count: 3,
            step: Some(10),
        })
        .unwrap();
        assert_eq!(v[2]["value"], 120);
    }

    #[test]
    fn name_pattern_pads_index() {
        let mut values = ParamValues::new();
        values.insert("p1".into(), Value::from("C:/tmp/clip.mp4"));
        let name = format_name("{template} #{index:04d} {p1.stem}", &tpl(), &values, 7, "");
        assert_eq!(name, "MyFlow #0007 clip");
    }

    #[test]
    fn suffix_uses_file_names() {
        let param = |id: &str, ty: &str, order: i32| -> ParamDef {
            serde_json::from_value(serde_json::json!({
                "id": id, "pointer": "", "label": id, "type": ty, "order": order
            }))
            .unwrap()
        };
        let mut t = tpl();
        t.parameters = vec![
            param("out", "dirPath", 0),
            param("audio", "filePath", 2),
            param("video", "filePath", 1),
            param("seed", "seed", 3),
        ];
        let axis = |id: &str, values: &[&str]| BatchAxis {
            parameter_id: id.into(),
            source: AxisSource::List {
                values: values.iter().map(|v| Value::from(*v)).collect(),
            },
        };
        let names = |base: &[(&str, &str)], axes: Vec<BatchAxis>, limit: usize| {
            let req = BatchRequest {
                template_id: "t1".into(),
                base_values: base
                    .iter()
                    .map(|(k, v)| (k.to_string(), Value::from(*v)))
                    .collect(),
                axes,
                name_pattern: None,
                max_retry: None,
                priority: None,
            };
            let (sets, _) = build_value_sets(&req, &t).unwrap();
            job_names(DEFAULT_NAME_PATTERN, &t, &req.axes, &sets, limit)
        };
        let video = || axis("video", &[r"V:\in\a.mkv", "V:/in/b.mkv"]);

        assert_eq!(
            names(
                &[("out", r"D:\out\"), ("audio", r"D:\bgm.wav")],
                vec![video()],
                9
            ),
            ["MyFlow a.mkv", "MyFlow b.mkv"],
            "軸でないパスは全ジョブで同じなので使わない"
        );
        assert_eq!(
            names(&[], vec![axis("audio", &["x.wav"]), video()], 9),
            ["MyFlow a.mkv + x.wav", "MyFlow b.mkv + x.wav"],
            "複数あればパラメータの並び順につなぐ"
        );
        assert_eq!(
            names(&[], vec![video(), axis("seed", &["1", "2"])], 3),
            ["MyFlow a.mkv #01", "MyFlow a.mkv #02", "MyFlow b.mkv #01"],
            "同じ名前になるものだけ番号を足す"
        );
        assert_eq!(
            names(
                &[],
                vec![axis("video", &["p/a.mkv", "q/a.mkv", "q/b.mkv"])],
                1
            ),
            ["MyFlow a.mkv #01"],
            "表示しない分との重なりも見る"
        );
        assert_eq!(
            names(&[("out", r"D:\out\")], vec![axis("seed", &["1"])], 9),
            ["MyFlow out"]
        );
        assert_eq!(
            names(&[("video", "")], vec![axis("seed", &["1", "2"])], 9),
            ["MyFlow #0001", "MyFlow #0002"],
            "パスが無ければ連番"
        );
    }

    #[test]
    fn cartesian_product_counts() {
        let req = BatchRequest {
            template_id: "t1".into(),
            base_values: ParamValues::new(),
            axes: vec![
                BatchAxis {
                    parameter_id: "a".into(),
                    source: AxisSource::List {
                        values: vec![Value::from(1), Value::from(2)],
                    },
                },
                BatchAxis {
                    parameter_id: "b".into(),
                    source: AxisSource::SequentialSeed {
                        base: 0,
                        count: 3,
                        step: None,
                    },
                },
            ],
            name_pattern: None,
            max_retry: None,
            priority: None,
        };
        let (sets, axes) = build_value_sets(&req, &tpl()).unwrap();
        assert_eq!(sets.len(), 6);
        assert_eq!(axes.len(), 2);
    }
}
