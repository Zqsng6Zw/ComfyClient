//! ComfyUI の HTTP API クライアント (SPEC §3.1 / §3.2)。

use crate::error::{AppError, Result};
use crate::settings::{ApiPrefixMode, Settings};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// `extra_data` に載せる目印のキー。
///
/// VHS の Meta Batch Manager は反復のたびに新しい `prompt_id` で自分を再投入するが、
/// `extra_data` はそのまま引き継ぐ。これを使って同じ実行の続きを見つける (SPEC §3.5)。
const RUN_TAG_KEY: &str = "comfyclient_run";
/// 続きを探すときに見る履歴の件数。全件だとワークフロー込みで巨大になりうる。
const SUCCESSOR_HISTORY_ITEMS: u32 = 64;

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
    /// ComfyUI のキュー番号。再投入されるたびに絶対値が大きくなる。
    pub number: f64,
}

impl HistoryEntry {
    fn from_json(entry: &Value) -> Self {
        let status = entry.get("status").cloned().unwrap_or(Value::Null);
        HistoryEntry {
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
            number: entry
                .pointer("/prompt/0")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0),
        }
    }

    /// 実行が終わっているか。ComfyUI は失敗・中断を `completed: false` かつ
    /// `status_str: "error"` で記録するので、`completed` だけでは判定できない。
    pub fn is_finished(&self) -> bool {
        self.completed || self.status_str.as_deref() == Some("error")
    }

    pub fn is_interrupted(&self) -> bool {
        self.messages.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|m| m.get(0).and_then(|k| k.as_str()) == Some("execution_interrupted"))
        })
    }

    /// Meta Batch の途中の反復か。VHS_VideoCombine は最後の反復以外で
    /// 動画の代わりに `{"unfinished_batch": [true]}` を返す (SPEC §3.5)。
    pub fn has_unfinished_batch(&self) -> bool {
        self.outputs.as_object().is_some_and(|nodes| {
            nodes
                .values()
                .any(|o| o.pointer("/unfinished_batch/0") == Some(&Value::Bool(true)))
        })
    }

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

/// キューまたは履歴に載っているプロンプトの見出し。
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedPrompt {
    pub prompt_id: String,
    pub number: f64,
    pub run_tag: Option<String>,
}

impl QueuedPrompt {
    /// `[number, prompt_id, prompt, extra_data, outputs]` という配列を読む。
    fn from_row(row: &Value) -> Option<Self> {
        Some(QueuedPrompt {
            prompt_id: row.get(1)?.as_str()?.to_string(),
            number: row.get(0).and_then(|v| v.as_f64()).unwrap_or(0.0),
            run_tag: row
                .get(3)
                .and_then(|e| e.get(RUN_TAG_KEY))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        })
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        self.run_tag.as_deref() == Some(tag)
    }
}

/// 同じ実行に属するもののうち、`after` の直後に投入されたものを選ぶ。
///
/// VHS は `-server.number` で再投入し、そのたびに `server.number` を増やす。
/// したがって絶対値が投入順になる。
fn pick_successor(
    after: f64,
    tag: &str,
    candidates: impl Iterator<Item = QueuedPrompt>,
) -> Option<String> {
    candidates
        .filter(|c| c.has_tag(tag) && c.number.abs() > after.abs())
        .min_by(|a, b| a.number.abs().total_cmp(&b.number.abs()))
        .map(|c| c.prompt_id)
}

#[derive(Debug, Clone, Default)]
pub struct QueueSnapshot {
    pub running: Vec<QueuedPrompt>,
    pub pending: Vec<QueuedPrompt>,
}

impl QueueSnapshot {
    pub fn contains(&self, prompt_id: &str) -> bool {
        self.running
            .iter()
            .chain(&self.pending)
            .any(|p| p.prompt_id == prompt_id)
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
    ///
    /// `run_tag` は再投入された続きを見つけるための目印 (SPEC §3.5)。
    pub async fn queue_prompt(
        &self,
        prompt: &Value,
        client_id: &str,
        run_tag: Option<&str>,
    ) -> Result<String> {
        let mut body = serde_json::json!({
            "prompt": prompt,
            "client_id": client_id,
        });
        if let Some(tag) = run_tag {
            body["extra_data"] = serde_json::json!({ RUN_TAG_KEY: tag });
        }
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
        Ok(Some(HistoryEntry::from_json(entry)))
    }

    /// 終わった反復 `entry` の次に投入されたプロンプトを探す (SPEC §3.5)。
    ///
    /// 反復が短いとポーリングの間に次も終わっていることがあるため、履歴も見る。
    /// プロンプトはキューから履歴へ移るので、必ずキューを先に読む
    /// （逆順だと、読む間に移ったものをどちらでも見落とす）。
    pub async fn find_successor(&self, entry: &HistoryEntry, tag: &str) -> Result<Option<String>> {
        let queue = self.queue().await?;

        let resp = self
            .http
            .get(self.url(&format!("/history?max_items={SUCCESSOR_HISTORY_ITEMS}")))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(AppError::Connection(format!(
                "GET /history が {} を返しました",
                resp.status()
            )));
        }
        let json: Value = resp.json().await?;
        let history = json
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter_map(|e| e.get("prompt").and_then(QueuedPrompt::from_row));

        Ok(pick_successor(
            entry.number,
            tag,
            queue
                .running
                .into_iter()
                .chain(queue.pending)
                .chain(history),
        ))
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
            running: extract_rows(json.get("queue_running")),
            pending: extract_rows(json.get("queue_pending")),
        })
    }

    /// 起動してから何か実行したか。
    pub async fn has_history(&self) -> Result<bool> {
        let resp = self
            .http
            .get(self.url("/history?max_items=1"))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(AppError::Connection(format!(
                "GET /history が {} を返しました",
                resp.status()
            )));
        }
        let json: Value = resp.json().await?;
        Ok(json.as_object().is_some_and(|m| !m.is_empty()))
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

    /// 指定したプロンプトだけを中断する。`prompt_id` を解さない古い ComfyUI では
    /// 全体の中断になるので、それが実行中だと確かめてから呼ぶこと。
    pub async fn interrupt_prompt(&self, prompt_id: &str) -> Result<()> {
        self.http
            .post(self.url("/interrupt"))
            .json(&serde_json::json!({ "prompt_id": prompt_id }))
            .send()
            .await?;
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

fn extract_rows(v: Option<&Value>) -> Vec<QueuedPrompt> {
    v.and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(QueuedPrompt::from_row).collect())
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
        let ids: Vec<_> = extract_rows(Some(&v))
            .into_iter()
            .map(|p| p.prompt_id)
            .collect();
        assert_eq!(ids, vec!["abc", "def"]);
    }

    fn entry(status: Value, outputs: Value) -> HistoryEntry {
        HistoryEntry::from_json(&serde_json::json!({
            "prompt": [5, "p", {}, {}, []], "status": status, "outputs": outputs,
        }))
    }

    #[test]
    fn detects_unfinished_meta_batch() {
        let ok = serde_json::json!({"status_str": "success", "completed": true, "messages": []});
        let mid = entry(
            ok.clone(),
            serde_json::json!({"3": {"unfinished_batch": [true]}}),
        );
        assert!(mid.is_success() && mid.has_unfinished_batch());
        let last = entry(
            ok,
            serde_json::json!({"3": {"gifs": [{"filename": "a.mp4"}]}}),
        );
        assert!(!last.has_unfinished_batch());
    }

    /// ComfyUI は失敗も中断も `completed: false` で記録する。
    #[test]
    fn errors_count_as_finished() {
        let e = entry(
            serde_json::json!({"status_str": "error", "completed": false,
                "messages": [["execution_interrupted", {}]]}),
            serde_json::json!({}),
        );
        assert!(e.is_finished() && !e.is_success() && e.is_interrupted());
    }

    fn row(number: i64, id: &str, tag: &str) -> Value {
        serde_json::json!([number, id, {}, {"client_id": "c", RUN_TAG_KEY: tag}, []])
    }

    #[test]
    fn successor_is_the_next_of_the_same_run() {
        let rows = serde_json::json!([
            row(-8, "third", "a"),
            row(5, "first", "a"),
            row(-7, "second", "a"),
            row(-6, "other", "b"),
            [6, "untagged", {}, {}, []],
        ]);
        let pick = |n: f64| pick_successor(n, "a", extract_rows(Some(&rows)).into_iter());
        assert_eq!(pick(5.0).as_deref(), Some("second"));
        assert_eq!(pick(-7.0).as_deref(), Some("third"));
        assert_eq!(pick(-8.0), None);
    }

    /// 次の反復がキューにいても、既に履歴へ移っていても見つけられる。
    #[tokio::test]
    async fn finds_successor_over_http() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut s = stream.unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if req.starts_with("GET /queue ") {
                    serde_json::json!({
                        "queue_running": [row(-7, "third", "a")], "queue_pending": []})
                } else if req.starts_with("GET /history?max_items=") {
                    serde_json::json!({
                        "first": {"prompt": row(5, "first", "a")},
                        "second": {"prompt": row(-6, "second", "a")}})
                } else {
                    panic!("unexpected request: {req}")
                }
                .to_string();
                write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let c = ComfyClient {
            http: reqwest::Client::new(),
            base_url: format!("http://{addr}"),
            prefix: String::new(),
        };
        let mut cur = entry(Value::Null, Value::Null);
        let next = c.find_successor(&cur, "a").await.unwrap();
        assert_eq!(next.as_deref(), Some("second"));
        cur.number = -6.0;
        let next = c.find_successor(&cur, "a").await.unwrap();
        assert_eq!(next.as_deref(), Some("third"));
        cur.number = -7.0;
        assert_eq!(c.find_successor(&cur, "a").await.unwrap(), None);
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
