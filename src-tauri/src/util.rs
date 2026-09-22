//! 小さなユーティリティ群。

use chrono::{DateTime, Local, SecondsFormat};
use serde_json::Value;

/// 現在時刻を RFC 3339（ローカルタイムゾーン、秒精度）で返す。
/// 文字列としての辞書順比較が時刻順と一致するよう、常に同じ形式で出力する。
pub fn now_iso() -> String {
    Local::now().to_rfc3339_opts(SecondsFormat::Millis, false)
}

pub fn parse_iso(s: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Local))
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// JSON Pointer (RFC 6901) の指す位置に値を書き込む。
///
/// SPEC §4.1 の不変条件どおり、ポインタ先が存在しない場合は失敗させる。
/// 新規キーを勝手に生やすと、基本ソースと無関係な場所に値が紛れ込むため。
pub fn set_by_pointer(root: &mut Value, pointer: &str, value: Value) -> Result<(), String> {
    if pointer.is_empty() {
        *root = value;
        return Ok(());
    }
    match root.pointer_mut(pointer) {
        Some(slot) => {
            *slot = value;
            Ok(())
        }
        None => Err(format!(
            "JSON Pointer `{pointer}` が基本ソース内に存在しません"
        )),
    }
}

pub fn pointer_exists(root: &Value, pointer: &str) -> bool {
    pointer.is_empty() || root.pointer(pointer).is_some()
}

/// Windows パスの `\` を `/` に正規化する (SPEC §5.3)。
///
/// ComfyUI 側の多くのノードは `/` 区切りを受け付ける一方、`\` は JSON 内で
/// エスケープが必要になり事故を招きやすいため、既定で有効にしている。
pub fn normalize_separator(path: &str) -> String {
    path.replace('\\', "/")
}

/// ファイル名（拡張子つき）を取り出す。バッチ生成の命名規則で使う。
pub fn file_name(path: &str) -> String {
    let p = path.replace('\\', "/");
    p.rsplit('/').next().unwrap_or(&p).to_string()
}

/// 拡張子を除いたファイル名。
pub fn file_stem(path: &str) -> String {
    let name = file_name(path);
    match name.rfind('.') {
        Some(i) if i > 0 => name[..i].to_string(),
        _ => name,
    }
}

pub fn extension_of(path: &str) -> Option<String> {
    let name = file_name(path);
    name.rfind('.')
        .filter(|i| *i > 0)
        .map(|i| name[i + 1..].to_ascii_lowercase())
}

/// ファイル名に使えない文字を `_` に置換する。
pub fn sanitize_file_name(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect::<String>()
        .trim_matches(['.', ' '])
        .to_string()
}

/// `serde_json::Value` を人が読める 1 行の文字列にする（リスト表示用）。
pub fn value_to_display(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}
