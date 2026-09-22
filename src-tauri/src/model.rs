//! SPEC §2 / §4 / §5 / §6 のドメインモデル。
//!
//! フロントエンドとは camelCase の JSON でやり取りする。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// ジョブの状態 (SPEC §6.1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobState {
    /// 未実行
    Pending,
    /// 実行中（リトライ待機中を含む）
    Running,
    /// 実行完了（`result` に成否を持つ）
    Completed,
    /// 要確認。起動時の状態復元で成否を判定できなかった (SPEC §7.2)
    Unknown,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Pending => "pending",
            JobState::Running => "running",
            JobState::Completed => "completed",
            JobState::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "running" => JobState::Running,
            "completed" => JobState::Completed,
            "unknown" => JobState::Unknown,
            _ => JobState::Pending,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobResult {
    Success,
    Failure,
}

impl JobResult {
    pub fn as_str(self) -> &'static str {
        match self {
            JobResult::Success => "success",
            JobResult::Failure => "failure",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "success" => Some(JobResult::Success),
            "failure" => Some(JobResult::Failure),
            _ => None,
        }
    }
}

/// 失敗の分類 (SPEC §3.4)。リトライ要否がこれで決まる。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureKind {
    /// 投入前・投入時の検証エラー。リトライしない。
    Validation,
    /// 接続不能・タイムアウト。リトライする。
    Connection,
    /// ComfyUI 実行中の例外（OOM 等）。リトライする。
    Runtime,
    /// 利用者による中断。リトライせず未実行に戻す。
    Interrupted,
    /// 判定不能。接続エラーと同様に扱う。
    Unknown,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FailureKind::Validation => "validation",
            FailureKind::Connection => "connection",
            FailureKind::Runtime => "runtime",
            FailureKind::Interrupted => "interrupted",
            FailureKind::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "validation" => Some(FailureKind::Validation),
            "connection" => Some(FailureKind::Connection),
            "runtime" => Some(FailureKind::Runtime),
            "interrupted" => Some(FailureKind::Interrupted),
            "unknown" => Some(FailureKind::Unknown),
            _ => None,
        }
    }

    /// SPEC §3.4 の表に従い、この分類がリトライ対象かを返す。
    pub fn is_retryable(self) -> bool {
        matches!(
            self,
            FailureKind::Connection | FailureKind::Runtime | FailureKind::Unknown
        )
    }
}

// ---------------------------------------------------------------------------
// パラメータの疑似型 (SPEC §5)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ParamType {
    String,
    Text,
    Int,
    Float,
    Bool,
    Enum,
    Seed,
    Color,
    /// 絶対パスをそのまま埋め込む
    FilePath,
    DirPath,
    /// ComfyUI の input/ にアップロードし、返却ファイル名を埋め込む
    ComfyInputFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorFormat {
    /// `#RRGGBB`
    #[default]
    Hex,
    /// `RRGGBB`
    HexNoHash,
    /// `[R, G, B]`
    RgbTuple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SeedMode {
    /// 固定値
    Fixed,
    /// 実行直前に乱数生成 (SPEC §5.2)
    Random,
    /// バッチ生成時に基準値から連番
    Increment,
    Decrement,
}

/// `seed` 型パラメータの値。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedValue {
    pub mode: SeedMode,
    /// `fixed` の値、`increment`/`decrement` の基準値
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<i64>,
}

impl Default for SeedValue {
    fn default() -> Self {
        SeedValue {
            mode: SeedMode::Random,
            value: None,
        }
    }
}

/// 入力補助用のオプション。型ごとに使うフィールドが異なる。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ParamOptions {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub precision: Option<u32>,
    pub max_length: Option<usize>,
    pub pattern: Option<String>,
    pub rows: Option<u32>,
    pub choices: Option<Vec<String>>,
    /// `filePath` / `comfyInputFile` で許可する拡張子（ドットなし）
    pub extensions: Option<Vec<String>>,
    /// 実行直前に存在確認を行うか (SPEC §5.4)
    pub must_exist: Option<bool>,
    pub format: Option<ColorFormat>,
}

/// テンプレート内のパラメータ定義 (SPEC §4.1)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamDef {
    pub id: String,
    /// RFC 6901 JSON Pointer。`source` 内に実在すること (SPEC §2.1)
    pub pointer: String,
    pub label: String,
    #[serde(rename = "type")]
    pub ty: ParamType,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default)]
    pub order: i32,
    /// ジョブリストに列として表示するか (SPEC §8.2)
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub options: ParamOptions,
}

// ---------------------------------------------------------------------------
// ジョブテンプレート (SPEC §4.1)
// ---------------------------------------------------------------------------

pub const TEMPLATE_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TemplateDefaults {
    pub max_retry: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobTemplate {
    #[serde(default = "default_format_version")]
    pub format_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// ComfyUI の Export (API) 出力そのもの
    pub source: Value,
    #[serde(default)]
    pub parameters: Vec<ParamDef>,
    #[serde(default)]
    pub defaults: TemplateDefaults,
}

fn default_format_version() -> u32 {
    TEMPLATE_FORMAT_VERSION
}

/// テンプレート一覧表示用の軽量ビュー（`source` を含まない）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSummary {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub parameter_count: usize,
    pub node_count: usize,
    /// 解決できない JSON Pointer を持つ場合、その一覧 (SPEC §4.1 不変条件)
    pub broken_pointers: Vec<String>,
    pub file_path: String,
}

// ---------------------------------------------------------------------------
// ジョブ (SPEC §4.2)
// ---------------------------------------------------------------------------

pub type ParamValues = BTreeMap<String, Value>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub name: String,
    pub template_id: String,
    pub template_name: String,
    /// 利用者が指定した値。実行しても書き換えない。
    /// seed の `random` 指定は `random` のまま残り、再実行で再抽選される。
    pub param_values: ParamValues,
    /// 実行時に確定した値（`random` シードの抽選結果など）。
    /// リトライ中は同じ入力で再試行するためこの値を使い回す (SPEC §6.4)。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_values: Option<ParamValues>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_prompt: Option<Value>,

    pub state: JobState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<JobResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<FailureKind>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    pub attempt: i64,
    pub max_retry: i64,
    pub priority: i64,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outputs: Option<Value>,

    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// ごみ箱に入れた時刻。`None` なら通常のジョブ。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
}

/// ジョブ新規作成の入力。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewJob {
    #[serde(default)]
    pub name: Option<String>,
    pub template_id: String,
    #[serde(default)]
    pub param_values: ParamValues,
    #[serde(default)]
    pub max_retry: Option<i64>,
    #[serde(default)]
    pub priority: Option<i64>,
}

/// ジョブリストのフィルタ・ソート条件 (SPEC §8.2)
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JobFilter {
    pub states: Option<Vec<JobState>>,
    pub results: Option<Vec<JobResult>>,
    pub template_ids: Option<Vec<String>>,
    /// 名前・パラメータ値の全文検索
    pub search: Option<String>,
    pub created_from: Option<String>,
    pub created_to: Option<String>,
    /// `true` ならごみ箱の中身だけを返す。既定（`None`/`false`）は未削除のみ。
    pub trashed: Option<bool>,
    pub sort_by: Option<String>,
    pub sort_desc: Option<bool>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

// ---------------------------------------------------------------------------
// 実行キューの状態 (SPEC §6.2)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueStatus {
    /// 実行中（先読み投入済みを含む）のジョブ ID
    pub active: Vec<String>,
    /// 実行待ちのジョブ ID（順序どおり）
    pub queued: Vec<String>,
    pub running: bool,
    /// 「今のジョブを終えて停止」が要求されている
    pub stopping: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatus {
    pub http_ok: bool,
    pub ws_ok: bool,
    /// プローブで確定した API プレフィックス（"" または "/api"）
    pub api_prefix: String,
    pub queue_remaining: Option<u64>,
    pub message: Option<String>,
}

// ---------------------------------------------------------------------------
// フロントエンドへ送るイベント
// ---------------------------------------------------------------------------

pub const EV_JOB_UPDATED: &str = "job-updated";
pub const EV_JOBS_INVALIDATED: &str = "jobs-invalidated";
pub const EV_QUEUE_CHANGED: &str = "queue-changed";
pub const EV_PROGRESS: &str = "job-progress";
pub const EV_CONNECTION: &str = "connection-changed";
pub const EV_LOG: &str = "app-log";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressEvent {
    pub job_id: String,
    pub value: u64,
    pub max: u64,
    pub node: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEvent {
    pub job_id: Option<String>,
    pub level: String,
    pub message: String,
    pub at: String,
}
