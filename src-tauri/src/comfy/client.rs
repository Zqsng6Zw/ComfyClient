//! ComfyUI の HTTP API クライアント (SPEC §3.1 / §3.2)。

use crate::error::{AppError, Result};
use crate::settings::{ApiPrefixMode, Settings};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

#[derive(Clone)]
pub struct ComfyClient {
    http: reqwest::Client,
    base_url: String,
    /// プローブで確定したプレフィックス。`""` または `"/api"`。
    prefix: String,
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub completed: bool,
    /// `"success"` / `"error"`
    pub status_str: Option<String>,
    pub messages: Value,
    pub outputs: Value,
}

impl HistoryEntry {
    pub fn is_success(&self) -> bool {
        self.status_str.as_deref() == Some("success")
    }

    /// `status.messages` から人が読めるエラー文言を組み立てる。
    pub fn error_summary(&self) -> Option<String> {
        let arr = self.messages.as_array()?;
        let mut parts: Vec<String> = Vec::new();
        for m in arr {
            let Some(pair) = m.as_array() else { continue };
            let kind = pair.first().and_then(|v| v.as_str()).unwrap_or("");
            if !kind.contains("error") {
                continue;
            }
            let data = pair.get(1).cloned().unwrap_or(Value::Null);
            let msg = data
                .get("exception_message")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let node = data
                .get("node_type")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            match (node, msg) {
                (Some(n), Some(m)) => parts.push(format!("[{n}] {m}")),
                (None, Some(m)) => parts.push(m),
                (Some(n), None) => parts.push(format!("[{n}] 実行エラー")),
                (None, None) => {}
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n"))
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct QueueSnapshot {
    pub running: Vec<String>,
    pub pending: Vec<String>,
}

impl QueueSnapshot {
    pub fn contains(&self, prompt_id: &str) -> bool {
        self.running.iter().any(|p| p == prompt_id) || self.pending.iter().any(|p| p == prompt_id)
    }
}

impl ComfyClient {
    /// 設定からクライアントを作り、必要なら API プレフィックスをプローブする (SPEC §3.1)。
    pub async fn connect(settings: &Settings) -> Result<Self> {
        let base_url = settings.normalized_base_url();
        if base_url.is_empty() {
            return Err(AppError::Input("ComfyUI のベース URL が空です".into()));
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(
                settings.comfyui.request_timeout_sec.max(1),
            ))
            .build()?;

        let prefix = match settings.comfyui.api_prefix {
            ApiPrefixMode::None => String::new(),
            ApiPrefixMode::Api => "/api".to_string(),
            ApiPrefixMode::Auto => probe_prefix(&http, &base_url).await?,
        };

        Ok(Self {
            http,
            base_url,
            prefix,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}{}", self.base_url, self.prefix, path)
    }

    /// `/ws?clientId=...` の URL。http(s) を ws(s) に読み替える。
    pub fn ws_url(&self, client_id: &str) -> String {
        let base = if let Some(rest) = self.base_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.base_url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            format!("ws://{}", self.base_url)
        };
        format!("{}{}/ws?clientId={}", base, self.prefix, client_id)
    }

    /// 出力ファイルのプレビュー URL (SPEC §8.3)。
    pub fn view_url(&self, filename: &str, subfolder: &str, kind: &str) -> String {
        self.url(&format!(
            "/view?filename={}&subfolder={}&type={}",
            urlencode(filename),
            urlencode(subfolder),
            urlencode(kind)
        ))
    }

    /// ワークフローを投入し `prompt_id` を返す (SPEC §6.3 手順 4)。
    ///
    /// HTTP 400 と非空の `node_errors` はいずれも `Validation` として返す。
    /// 呼び出し側はこれをリトライ対象外として扱う。
    pub async fn queue_prompt(&self, prompt: &Value, client_id: &str) -> Result<String> {
        let body = serde_json::json!({
            "prompt": prompt,
            "client_id": client_id,
        });
        let resp = self
            .http
            .post(self.url("/prompt"))
            .json(&body)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();

        if status.as_u16() == 400 || status.is_client_error() {
            return Err(AppError::Validation(format_node_errors(&text)));
        }
        if !status.is_success() {
            return Err(AppError::Connection(format!(
                "POST /prompt が {status} を返しました: {}",
                truncate(&text, 500)
            )));
        }

        let json: Value = serde_json::from_str(&text).map_err(|e| {
            AppError::Connection(format!("POST /prompt の応答を解釈できません: {e}"))
        })?;

        if let Some(errs) = json.get("node_errors") {
            let non_empty = errs.as_object().map(|o| !o.is_empty()).unwrap_or(false);
            if non_empty {
                return Err(AppError::Validation(format_node_errors(&text)));
            }
        }

        json.get("prompt_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| {
                AppError::Connection("POST /prompt の応答に prompt_id がありません".into())
            })
    }

    /// 実行結果を取得する。履歴に存在しなければ `None`。
    ///
    /// ComfyUI の履歴はインメモリで、ComfyUI 再起動で失われる点に注意 (SPEC §7.2)。
    pub async fn history(&self, prompt_id: &str) -> Result<Option<HistoryEntry>> {
        let resp = self
            .http
            .get(self.url(&format!("/history/{prompt_id}")))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let json: Value = resp.json().await?;
        let Some(entry) = json.get(prompt_id) else {
            return Ok(None);
        };
        let status = entry.get("status").cloned().unwrap_or(Value::Null);
        Ok(Some(HistoryEntry {
            completed: status
                .get("completed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            status_str: status
                .get("status_str")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            messages: status.get("messages").cloned().unwrap_or(Value::Null),
            outputs: entry.get("outputs").cloned().unwrap_or(Value::Null),
        }))
    }

    pub async fn queue(&self) -> Result<QueueSnapshot> {
        let resp = self.http.get(self.url("/queue")).send().await?;
        if !resp.status().is_success() {
            return Err(AppError::Connection(format!(
                "GET /queue が {} を返しました",
                resp.status()
            )));
        }
        let json: Value = resp.json().await?;
        Ok(QueueSnapshot {
            running: extract_prompt_ids(json.get("queue_running")),
            pending: extract_prompt_ids(json.get("queue_pending")),
        })
    }

    pub async fn queue_remaining(&self) -> Result<u64> {
        let resp = self.http.get(self.url("/prompt")).send().await?;
        let json: Value = resp.json().await?;
        Ok(json
            .get("exec_info")
            .and_then(|e| e.get("queue_remaining"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0))
    }

    /// 実行中のジョブを中断する (SPEC §6.6)。
    pub async fn interrupt(&self) -> Result<()> {
        let resp = self.http.post(self.url("/interrupt")).send().await?;
        if !resp.status().is_success() {
            return Err(AppError::Connection(format!(
                "POST /interrupt が {} を返しました",
                resp.status()
            )));
        }
        Ok(())
    }

    /// 先読み投入したが未開始のジョブをキューから取り消す (SPEC §6.5 / §6.6)。
    pub async fn delete_from_queue(&self, prompt_ids: &[String]) -> Result<()> {
        if prompt_ids.is_empty() {
            return Ok(());
        }
        let body = serde_json::json!({ "delete": prompt_ids });
        self.http
            .post(self.url("/queue"))
            .json(&body)
            .send()
            .await?;
        Ok(())
    }

    /// 出力ファイルの中身を取得する (SPEC §8.3 のプレビュー用)。
    ///
    /// WebView から `/view` を直接読ませると WebView 側のセキュリティ制約で
    /// ブロックされるため、コア側で取得してフロントエンドに渡す。
    /// `max_bytes` を超えるもの、取得できないものは `None` を返し、
    /// 呼び出し側はファイル名表示にフォールバックする。
    pub async fn fetch_bytes(
        &self,
        url: &str,
        max_bytes: usize,
    ) -> Result<Option<(String, Vec<u8>)>> {
        let resp = self.http.get(url).send().await?;
        if !resp.status().is_success() {
            return Ok(None);
        }

        // Content-Length が分かるなら、本文をダウンロードする前に弾く
        if resp
            .content_length()
            .is_some_and(|n| n as usize > max_bytes)
        {
            return Ok(None);
        }

        let mime = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();

        let bytes = resp.bytes().await?;
        if bytes.len() > max_bytes {
            return Ok(None);
        }
        Ok(Some((mime, bytes.to_vec())))
    }

    pub async fn object_info(&self) -> Result<Value> {
        let resp = self.http.get(self.url("/object_info")).send().await?;
        Ok(resp.json().await?)
    }

    pub async fn system_stats(&self) -> Result<Value> {
        let resp = self.http.get(self.url("/system_stats")).send().await?;
        Ok(resp.json().await?)
    }

    /// ローカルファイルを ComfyUI の `input/` にアップロードする (SPEC §5.3)。
    /// 戻り値は `(name, subfolder)`。
    pub async fn upload_input_file(&self, path: &Path) -> Result<(String, String)> {
        let bytes = tokio::fs::read(path).await?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                AppError::Input(format!("ファイル名を取得できません: {}", path.display()))
            })?
            .to_string();

        let part = reqwest::multipart::Part::bytes(bytes).file_name(file_name.clone());
        let form = reqwest::multipart::Form::new()
            .part("image", part)
            .text("type", "input")
            .text("overwrite", "true");

        let resp = self
            .http
            .post(self.url("/upload/image"))
            .multipart(form)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(AppError::Connection(format!(
                "アップロードに失敗しました ({status}): {}",
                truncate(&text, 300)
            )));
        }
        let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let name = json
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&file_name)
            .to_string();
        let subfolder = json
            .get("subfolder")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Ok((name, subfolder))
    }
}

/// `/api` が生きていればそちらを、駄目なら素のルートを使う (SPEC §3.1)。
async fn probe_prefix(http: &reqwest::Client, base_url: &str) -> Result<String> {
    for candidate in ["/api", ""] {
        let url = format!("{base_url}{candidate}/system_stats");
        if let Ok(resp) = http.get(&url).send().await {
            if resp.status().is_success() {
                return Ok(candidate.to_string());
            }
        }
    }
    Err(AppError::Connection(format!(
        "{base_url} で ComfyUI が応答しません。ComfyUI が起動しているか、\
         ベース URL が正しいかを確認してください。"
    )))
}

/// `queue_running` / `queue_pending` の要素は `[number, prompt_id, prompt, extra, outputs]`
/// という配列なので、2 番目の要素だけを取り出す。
fn extract_prompt_ids(v: Option<&Value>) -> Vec<String> {
    v.and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_array()
                        .and_then(|a| a.get(1))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `node_errors` を人が読める形に整形する。
fn format_node_errors(body: &str) -> String {
    let Ok(json) = serde_json::from_str::<Value>(body) else {
        return truncate(body, 800);
    };

    let mut parts: Vec<String> = Vec::new();

    if let Some(err) = json.get("error") {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("ワークフローが拒否されました");
        let details = err.get("details").and_then(|v| v.as_str()).unwrap_or("");
        if details.is_empty() {
            parts.push(msg.to_string());
        } else {
            parts.push(format!("{msg} ({details})"));
        }
    }

    if let Some(nodes) = json.get("node_errors").and_then(|v| v.as_object()) {
        for (node_id, ne) in nodes {
            let class_type = ne
                .get("class_type")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let errs = ne.get("errors").and_then(|v| v.as_array());
            match errs {
                Some(list) => {
                    for e in list {
                        let m = e
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("エラー");
                        let d = e.get("details").and_then(|v| v.as_str()).unwrap_or("");
                        parts.push(
                            format!("ノード {node_id} ({class_type}): {m} {d}")
                                .trim_end()
                                .to_string(),
                        );
                    }
                }
                None => parts.push(format!("ノード {node_id} ({class_type}) でエラー")),
            }
        }
    }

    if parts.is_empty() {
        truncate(body, 800)
    } else {
        parts.join("\n")
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let head: String = s.chars().take(n).collect();
        format!("{head}…")
    }
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_prompt_ids_from_queue_rows() {
        let v = serde_json::json!([[0, "abc", {}, {}, []], [1, "def", {}, {}, []]]);
        assert_eq!(extract_prompt_ids(Some(&v)), vec!["abc", "def"]);
    }

    #[test]
    fn formats_node_errors_readably() {
        let body = r#"{"error":{"message":"Prompt outputs failed validation","details":""},
          "node_errors":{"3":{"class_type":"KSampler","errors":[{"message":"Value not in list","details":"steps"}]}}}"#;
        let s = format_node_errors(body);
        assert!(s.contains("KSampler"));
        assert!(s.contains("Value not in list"));
    }

    #[test]
    fn ws_url_switches_scheme() {
        let c = ComfyClient {
            http: reqwest::Client::new(),
            base_url: "http://127.0.0.1:8188".into(),
            prefix: "/api".into(),
        };
        assert_eq!(c.ws_url("abc"), "ws://127.0.0.1:8188/api/ws?clientId=abc");
    }
}
