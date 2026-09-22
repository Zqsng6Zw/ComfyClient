//! ComfyUI の WebSocket 監視 (SPEC §3.3 の主系)。
//!
//! ここで受け取るイベントは低遅延通知に徹し、成否の最終判定は `/history` を正とする。
//! 切断中もポーリング側が動き続けるため、WS が落ちても実行は止まらない。

use crate::error::Result;
use futures_util::StreamExt;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub enum ComfyEvent {
    Status {
        queue_remaining: u64,
    },
    ExecutionStart {
        prompt_id: String,
    },
    /// `node` が `None` になったら、その `prompt_id` の実行が終わったことを示す。
    Executing {
        prompt_id: Option<String>,
        node: Option<String>,
    },
    Progress {
        prompt_id: Option<String>,
        node: Option<String>,
        value: u64,
        max: u64,
    },
    Executed {
        prompt_id: Option<String>,
        node: Option<String>,
    },
    ExecutionError {
        prompt_id: Option<String>,
        message: String,
    },
    ExecutionInterrupted {
        prompt_id: Option<String>,
    },
    ExecutionSuccess {
        prompt_id: Option<String>,
    },
    Connected,
    Disconnected {
        reason: String,
    },
}

pub struct WsHandle {
    tx: broadcast::Sender<ComfyEvent>,
    connected: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl WsHandle {
    pub fn spawn(url: String) -> Self {
        let (tx, _) = broadcast::channel(512);
        let connected = Arc::new(AtomicBool::new(false));

        let task = {
            let tx = tx.clone();
            let connected = connected.clone();
            tokio::spawn(async move { run_loop(url, tx, connected).await })
        };

        WsHandle {
            tx,
            connected,
            task: Some(task),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ComfyEvent> {
        self.tx.subscribe()
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub fn stop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
        self.connected.store(false, Ordering::Relaxed);
    }
}

impl Drop for WsHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 切断されたら指数バックオフで再接続し続ける。
async fn run_loop(url: String, tx: broadcast::Sender<ComfyEvent>, connected: Arc<AtomicBool>) {
    let mut backoff_secs = 1u64;

    loop {
        match tokio_tungstenite::connect_async(&url).await {
            Ok((stream, _resp)) => {
                connected.store(true, Ordering::Relaxed);
                let _ = tx.send(ComfyEvent::Connected);
                backoff_secs = 1;

                let (_sink, mut source) = stream.split();
                while let Some(msg) = source.next().await {
                    match msg {
                        // バイナリフレームはプレビュー画像。ここでは扱わない。
                        Ok(m) if m.is_binary() => continue,
                        Ok(m) => {
                            if let Ok(text) = m.to_text() {
                                if let Some(ev) = parse_event(text) {
                                    let _ = tx.send(ev);
                                }
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(ComfyEvent::Disconnected {
                                reason: e.to_string(),
                            });
                            break;
                        }
                    }
                }

                connected.store(false, Ordering::Relaxed);
                let _ = tx.send(ComfyEvent::Disconnected {
                    reason: "接続が閉じられました".into(),
                });
            }
            Err(e) => {
                connected.store(false, Ordering::Relaxed);
                let _ = tx.send(ComfyEvent::Disconnected {
                    reason: e.to_string(),
                });
            }
        }

        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(30);
    }
}

pub fn parse_event(text: &str) -> Option<ComfyEvent> {
    let json: Value = serde_json::from_str(text).ok()?;
    let kind = json.get("type")?.as_str()?;
    let data = json.get("data").cloned().unwrap_or(Value::Null);

    let prompt_id = data
        .get("prompt_id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let node = data
        .get("node")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    Some(match kind {
        "status" => ComfyEvent::Status {
            queue_remaining: data
                .get("status")
                .and_then(|s| s.get("exec_info"))
                .and_then(|e| e.get("queue_remaining"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
        },
        "execution_start" => ComfyEvent::ExecutionStart {
            prompt_id: prompt_id?,
        },
        "executing" => ComfyEvent::Executing { prompt_id, node },
        "progress" => ComfyEvent::Progress {
            prompt_id,
            node,
            value: data.get("value").and_then(|v| v.as_u64()).unwrap_or(0),
            max: data.get("max").and_then(|v| v.as_u64()).unwrap_or(0),
        },
        "executed" => ComfyEvent::Executed { prompt_id, node },
        "execution_error" => ComfyEvent::ExecutionError {
            prompt_id,
            message: format_execution_error(&data),
        },
        "execution_interrupted" => ComfyEvent::ExecutionInterrupted { prompt_id },
        "execution_success" => ComfyEvent::ExecutionSuccess { prompt_id },
        // execution_cached など、ジョブ管理に影響しないものは無視する。
        _ => return None,
    })
}

fn format_execution_error(data: &Value) -> String {
    let node_type = data.get("node_type").and_then(|v| v.as_str());
    let node_id = data.get("node_id").and_then(|v| v.as_str());
    let msg = data
        .get("exception_message")
        .and_then(|v| v.as_str())
        .unwrap_or("実行エラー");
    let ex_type = data.get("exception_type").and_then(|v| v.as_str());

    let head = match (node_id, node_type) {
        (Some(id), Some(t)) => format!("ノード {id} ({t})"),
        (None, Some(t)) => format!("ノード {t}"),
        (Some(id), None) => format!("ノード {id}"),
        (None, None) => "実行".to_string(),
    };
    match ex_type {
        Some(t) => format!("{head}: {t}: {msg}"),
        None => format!("{head}: {msg}"),
    }
}

/// ベース URL と client_id から WS URL を組み立てるヘルパ（テスト用途を含む）。
pub fn build_ws_url(base_url: &str, prefix: &str, client_id: &str) -> Result<String> {
    let base = if let Some(rest) = base_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        format!("ws://{base_url}")
    };
    Ok(format!("{base}{prefix}/ws?clientId={client_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executing_with_null_node_means_done() {
        let ev = parse_event(r#"{"type":"executing","data":{"node":null,"prompt_id":"p1"}}"#);
        match ev {
            Some(ComfyEvent::Executing { prompt_id, node }) => {
                assert_eq!(prompt_id.as_deref(), Some("p1"));
                assert!(node.is_none());
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parses_progress() {
        let ev = parse_event(
            r#"{"type":"progress","data":{"value":3,"max":20,"prompt_id":"p1","node":"7"}}"#,
        );
        match ev {
            Some(ComfyEvent::Progress { value, max, .. }) => {
                assert_eq!((value, max), (3, 20));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn error_message_includes_node_and_exception() {
        let ev = parse_event(
            r#"{"type":"execution_error","data":{"prompt_id":"p1","node_id":"9",
                "node_type":"KSampler","exception_type":"OutOfMemoryError",
                "exception_message":"CUDA out of memory"}}"#,
        );
        match ev {
            Some(ComfyEvent::ExecutionError { message, .. }) => {
                assert!(message.contains("KSampler"));
                assert!(message.contains("CUDA out of memory"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn unknown_types_are_ignored() {
        assert!(parse_event(r#"{"type":"execution_cached","data":{}}"#).is_none());
    }
}
