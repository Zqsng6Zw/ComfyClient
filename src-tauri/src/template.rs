//! ジョブテンプレートのファイル入出力 (SPEC §1.3 / §4.1)。
//!
//! テンプレートは `<templatesDir>/*.jobtemplate.json` として保存する。
//! 二重拡張子にしているのは、基本ソース（Export (API) の生 JSON）と
//! 一目で区別できるようにするため。

use crate::error::{AppError, Result};
use crate::model::*;
use crate::util;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const TEMPLATE_EXT: &str = ".jobtemplate.json";

/// ディレクトリ内のテンプレートファイルを列挙する。
pub fn template_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.ends_with(TEMPLATE_EXT))
                    .unwrap_or(false)
        })
        .collect();
    out.sort();
    out
}

pub fn load_all(dir: &Path) -> Vec<(PathBuf, JobTemplate)> {
    template_files(dir)
        .into_iter()
        .filter_map(|p| match read_file(&p) {
            Ok(t) => Some((p, t)),
            Err(e) => {
                log::warn!("テンプレート {} の読み込みに失敗: {e}", p.display());
                None
            }
        })
        .collect()
}

pub fn read_file(path: &Path) -> Result<JobTemplate> {
    let text = std::fs::read_to_string(path)?;
    let tpl: JobTemplate = serde_json::from_str(&text)?;
    Ok(tpl)
}

pub fn find_path_by_id(dir: &Path, id: &str) -> Option<PathBuf> {
    load_all(dir)
        .into_iter()
        .find(|(_, t)| t.id == id)
        .map(|(p, _)| p)
}

pub fn load_by_id(dir: &Path, id: &str) -> Result<JobTemplate> {
    load_all(dir)
        .into_iter()
        .find(|(_, t)| t.id == id)
        .map(|(_, t)| t)
        .ok_or_else(|| AppError::NotFound(format!("テンプレート {id}")))
}

/// テンプレートを保存する。既存 ID のファイルがあればそこへ上書きし、
/// なければ名前と ID から新しいファイル名を組み立てる。
pub fn save(dir: &Path, tpl: &JobTemplate) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = find_path_by_id(dir, &tpl.id).unwrap_or_else(|| dir.join(file_name_for(tpl)));
    let text = serde_json::to_string_pretty(tpl)?;
    // 書き込み途中の異常終了でテンプレートを失わないよう、一時ファイル経由で置き換える。
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// ごみ箱ディレクトリ。`load_all` は `read_dir` でファイルだけを拾うため、
/// ここに移したテンプレートは一覧に現れない。
pub const TRASH_DIR: &str = ".trash";

/// テンプレートをごみ箱へ移す。戻り値は移動先のパスで、`restore` に渡せば戻せる。
///
/// ファイルを消さないのは、テンプレートが手で作り込んだ資産であり、
/// 誤操作で失うと痛手が大きいため。
pub fn move_to_trash(dir: &Path, id: &str) -> Result<PathBuf> {
    let path =
        find_path_by_id(dir, id).ok_or_else(|| AppError::NotFound(format!("テンプレート {id}")))?;
    let trash = dir.join(TRASH_DIR);
    std::fs::create_dir_all(&trash)?;

    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("template.jobtemplate.json");
    // 同名のものを何度も捨てても上書きしないよう時刻を前置きする
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let dest = trash.join(format!("{stamp}-{name}"));

    std::fs::rename(&path, &dest)?;
    Ok(dest)
}

/// ごみ箱からテンプレートを戻す。
pub fn restore_from_trash(dir: &Path, trash_path: &Path) -> Result<PathBuf> {
    if !trash_path.is_file() {
        return Err(AppError::NotFound(format!(
            "ごみ箱に {} がありません",
            trash_path.display()
        )));
    }
    // 移動時に付けた `YYYYmmdd-HHMMSS-` を取り除いて元の名前に戻す
    let name = trash_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let original = name
        .split_once('-')
        .and_then(|(_, rest)| rest.split_once('-'))
        .map(|(_, rest)| rest)
        .unwrap_or(name);

    std::fs::create_dir_all(dir)?;
    let mut dest = dir.join(original);
    let mut n = 1;
    while dest.exists() {
        dest = dir.join(format!("{n}-{original}"));
        n += 1;
    }
    std::fs::rename(trash_path, &dest)?;
    Ok(dest)
}

/// ごみ箱の中身を完全に削除する。
pub fn empty_trash(dir: &Path) -> Result<usize> {
    let trash = dir.join(TRASH_DIR);
    let Ok(entries) = std::fs::read_dir(&trash) else {
        return Ok(0);
    };
    let mut n = 0;
    for entry in entries.flatten() {
        if entry.path().is_file() && std::fs::remove_file(entry.path()).is_ok() {
            n += 1;
        }
    }
    Ok(n)
}

fn file_name_for(tpl: &JobTemplate) -> String {
    let stem = util::sanitize_file_name(&tpl.name);
    let stem = if stem.is_empty() {
        "template".to_string()
    } else {
        stem
    };
    let short = tpl.id.chars().take(8).collect::<String>();
    format!("{stem}-{short}{TEMPLATE_EXT}")
}

/// 基本ソース（Export (API) の JSON）から新しいテンプレートの骨組みを作る。
pub fn from_source(name: &str, source: Value) -> Result<JobTemplate> {
    if !source.is_object() {
        return Err(AppError::Input(
            "基本ソースはノード ID をキーとする JSON オブジェクトである必要があります。\
             ComfyUI の「Export (API)」で出力したファイルを指定してください。"
                .into(),
        ));
    }
    let now = util::now_iso();
    Ok(JobTemplate {
        format_version: TEMPLATE_FORMAT_VERSION,
        id: util::new_id(),
        name: name.to_string(),
        description: None,
        created_at: now.clone(),
        updated_at: now,
        source,
        parameters: Vec::new(),
        defaults: TemplateDefaults::default(),
    })
}

/// Export (API) の JSON かどうかを大まかに判定する。
///
/// UI 形式（`nodes` 配列を持つ通常の保存形式）を誤って読み込ませた場合に、
/// 分かりやすいエラーを出すために使う。
pub fn looks_like_api_format(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    if obj.contains_key("nodes") && obj.contains_key("links") {
        return false; // UI 形式
    }
    !obj.is_empty()
        && obj
            .values()
            .all(|n| n.get("class_type").is_some() && n.get("inputs").is_some())
}

/// `source` 内に解決できないポインタを列挙する (SPEC §4.1 不変条件)。
pub fn broken_pointers(tpl: &JobTemplate) -> Vec<String> {
    tpl.parameters
        .iter()
        .filter(|p| !util::pointer_exists(&tpl.source, &p.pointer))
        .map(|p| p.pointer.clone())
        .collect()
}

pub fn summarize(path: &Path, tpl: &JobTemplate) -> TemplateSummary {
    TemplateSummary {
        id: tpl.id.clone(),
        name: tpl.name.clone(),
        description: tpl.description.clone(),
        created_at: tpl.created_at.clone(),
        updated_at: tpl.updated_at.clone(),
        parameter_count: tpl.parameters.len(),
        node_count: tpl.source.as_object().map(|o| o.len()).unwrap_or(0),
        broken_pointers: broken_pointers(tpl),
        file_path: path.to_string_lossy().to_string(),
    }
}

/// 保存前の整合性チェック。パラメータ ID の重複と空ポインタを弾く。
pub fn validate_for_save(tpl: &JobTemplate) -> Result<()> {
    if tpl.name.trim().is_empty() {
        return Err(AppError::Input("テンプレート名を入力してください".into()));
    }
    let mut seen = std::collections::HashSet::new();
    for p in &tpl.parameters {
        if p.id.trim().is_empty() {
            return Err(AppError::Input("パラメータ ID が空です".into()));
        }
        if !seen.insert(p.id.as_str()) {
            return Err(AppError::Input(format!(
                "パラメータ ID `{}` が重複しています",
                p.id
            )));
        }
        if p.pointer.trim().is_empty() {
            return Err(AppError::Input(format!(
                "パラメータ `{}` の JSON Pointer が空です",
                p.label
            )));
        }
        if !p.pointer.starts_with('/') {
            return Err(AppError::Input(format!(
                "JSON Pointer は `/` で始まる必要があります: `{}`",
                p.pointer
            )));
        }
    }
    Ok(())
}

/// ノードを走査して、パラメータ化できそうな入力を候補として列挙する。
/// テンプレート編集画面の入力補助に使う。
pub fn suggest_parameters(source: &Value) -> Vec<Value> {
    let Some(obj) = source.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (node_id, node) in obj {
        let class_type = node
            .get("class_type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = node
            .get("_meta")
            .and_then(|m| m.get("title"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let Some(inputs) = node.get("inputs").and_then(|v| v.as_object()) else {
            continue;
        };
        for (key, val) in inputs {
            // 配列は他ノードへのリンク（[node_id, slot]）なのでパラメータ化できない。
            if val.is_array() || val.is_object() {
                continue;
            }
            out.push(serde_json::json!({
                "pointer": format!("/{}/inputs/{}", escape_pointer_token(node_id), escape_pointer_token(key)),
                "nodeId": node_id,
                "classType": class_type,
                "nodeTitle": title,
                "inputName": key,
                "currentValue": val,
                "suggestedType": suggest_type(&class_type, key, val),
            }));
        }
    }
    out.sort_by(|a, b| {
        let ka = a.get("nodeId").and_then(|v| v.as_str()).unwrap_or("");
        let kb = b.get("nodeId").and_then(|v| v.as_str()).unwrap_or("");
        natural_cmp(ka, kb)
    });
    out
}

/// RFC 6901 のトークンエスケープ（`~` → `~0`、`/` → `~1`）。
pub fn escape_pointer_token(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

// ---------------------------------------------------------------------------
// /object_info からの入力仕様抽出 (SPEC §5.5)
// ---------------------------------------------------------------------------

/// ComfyUI が申告する 1 入力の仕様。
///
/// `ckpt_name` や `sampler_name` のように選択肢が決まっている入力を
/// 手入力させずに済ませるために使う。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputSpec {
    pub pointer: String,
    pub class_type: String,
    pub input_name: String,
    /// 選択肢。ComfyUI が候補リストを返す入力（combo）でのみ `Some`
    pub choices: Option<Vec<String>>,
    /// `INT` / `FLOAT` / `STRING` / `BOOLEAN` など
    pub type_name: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub multiline: bool,
    pub tooltip: Option<String>,
}

/// テンプレートが使っているノードの入力仕様だけを `/object_info` から抜き出す。
///
/// `/object_info` は数 MB になるため、フロントエンドへは関係する入力だけを渡す。
pub fn collect_input_specs(source: &Value, object_info: &Value) -> Vec<InputSpec> {
    let Some(nodes) = source.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();

    for (node_id, node) in nodes {
        let class_type = node
            .get("class_type")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let Some(node_def) = object_info.get(class_type) else {
            continue;
        };
        let Some(inputs) = node.get("inputs").and_then(|v| v.as_object()) else {
            continue;
        };

        for (input_name, current) in inputs {
            // 配列・オブジェクトは他ノードへのリンクなのでパラメータ化できない
            if current.is_array() || current.is_object() {
                continue;
            }
            let Some(raw) = find_input_def(node_def, input_name) else {
                continue;
            };
            let mut spec = parse_input_def(raw);
            spec.pointer = format!(
                "/{}/inputs/{}",
                escape_pointer_token(node_id),
                escape_pointer_token(input_name)
            );
            spec.class_type = class_type.to_string();
            spec.input_name = input_name.clone();
            out.push(spec);
        }
    }
    out
}

/// `input.required` / `input.optional` のどちらに置かれていても拾う。
fn find_input_def<'a>(node_def: &'a Value, input_name: &str) -> Option<&'a Value> {
    let input = node_def.get("input")?;
    ["required", "optional"]
        .iter()
        .find_map(|section| input.get(section)?.get(input_name))
}

/// ComfyUI の入力定義は `[型または選択肢リスト, オプション]` という形をしている。
fn parse_input_def(raw: &Value) -> InputSpec {
    let mut spec = InputSpec::default();
    let Some(arr) = raw.as_array() else {
        return spec;
    };

    match arr.first() {
        // 第 1 要素が配列なら選択肢（combo）
        Some(Value::Array(list)) => {
            spec.choices = Some(
                list.iter()
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect(),
            );
        }
        Some(Value::String(t)) => spec.type_name = Some(t.clone()),
        _ => {}
    }

    if let Some(opts) = arr.get(1).and_then(|v| v.as_object()) {
        spec.min = opts.get("min").and_then(|v| v.as_f64());
        spec.max = opts.get("max").and_then(|v| v.as_f64());
        spec.step = opts.get("step").and_then(|v| v.as_f64());
        spec.multiline = opts
            .get("multiline")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        spec.tooltip = opts
            .get("tooltip")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        // 一部のノードは選択肢を options 側に置く
        if spec.choices.is_none() {
            if let Some(list) = opts.get("options").and_then(|v| v.as_array()) {
                spec.choices = Some(
                    list.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect(),
                );
            }
        }
    }

    spec
}

/// ノード種別・入力名・現在値から疑似型を推定する (SPEC §5.5 の簡易版)。
fn suggest_type(class_type: &str, input_name: &str, value: &Value) -> ParamType {
    let lname = input_name.to_ascii_lowercase();
    if lname == "seed" || lname == "noise_seed" {
        return ParamType::Seed;
    }
    if lname.contains("path") || lname.contains("directory") || lname.contains("folder") {
        return if lname.contains("dir") || lname.contains("folder") {
            ParamType::DirPath
        } else {
            ParamType::FilePath
        };
    }
    // 標準の LoadImage 系は input/ 相対のファイル名しか取らない (SPEC §5.3)
    if matches!(class_type, "LoadImage" | "LoadImageMask" | "LoadAudio")
        && matches!(lname.as_str(), "image" | "audio")
    {
        return ParamType::ComfyInputFile;
    }
    match value {
        Value::Bool(_) => ParamType::Bool,
        Value::Number(n) if n.is_i64() || n.is_u64() => ParamType::Int,
        Value::Number(_) => ParamType::Float,
        Value::String(s) => {
            if lname.contains("prompt") || lname == "text" || s.len() > 60 {
                ParamType::Text
            } else {
                ParamType::String
            }
        }
        _ => ParamType::String,
    }
}

/// ノード ID は数値文字列であることが多いため、数値として比較する。
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<i64>(), b.parse::<i64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        _ => a.cmp(b),
    }
}
