use serde::{Serialize, Serializer};

/// アプリ全体で使うエラー型。
///
/// Tauri コマンドの戻り値に載せるため `Serialize` を実装しており、
/// フロントエンドには単なる文字列として渡る。
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("ComfyUI に接続できません: {0}")]
    Connection(String),

    /// ComfyUI がワークフローを受理しなかった（node_errors / HTTP 400）。
    /// SPEC §3.4 の `validation` に対応し、リトライ対象にしない。
    #[error("ワークフローが受理されませんでした: {0}")]
    Validation(String),

    #[error("入力エラー: {0}")]
    Input(String),

    #[error("見つかりません: {0}")]
    NotFound(String),

    #[error("データベースエラー: {0}")]
    Db(String),

    #[error("JSON エラー: {0}")]
    Json(String),

    #[error("I/O エラー: {0}")]
    Io(String),

    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, AppError>;

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Db(e.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::Json(e.to_string())
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Io(e.to_string())
    }
}

impl From<reqwest::Error> for AppError {
    fn from(e: reqwest::Error) -> Self {
        AppError::Connection(e.to_string())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::Other(e.to_string())
    }
}
