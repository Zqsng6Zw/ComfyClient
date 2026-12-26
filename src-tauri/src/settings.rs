//! アプリケーション設定 (SPEC §10)。`%APPDATA%/ComfyClient/settings.json` に保存する。

use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApiPrefixMode {
    /// 起動時にプローブして決定 (SPEC §3.1)
    #[default]
    Auto,
    /// プレフィックスなし（`/prompt`）
    None,
    /// `/api` プレフィックス（`/api/prompt`）
    Api,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ComfyUiSettings {
    pub base_url: String,
    pub api_prefix: ApiPrefixMode,
    pub request_timeout_sec: u64,
}

impl Default for ComfyUiSettings {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8188".into(),
            api_prefix: ApiPrefixMode::Auto,
            request_timeout_sec: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PollingSettings {
    /// `/history` ポーリング間隔 (SPEC §3.3 の従系)
    pub history_interval_ms: u64,
}

impl Default for PollingSettings {
    fn default() -> Self {
        Self {
            history_interval_ms: 2000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RetrySettings {
    pub max_retry: i64,
    /// `connection` 失敗時のバックオフ（秒）
    pub backoff_connection: Vec<u64>,
    /// `runtime` 失敗時のバックオフ（秒）
    pub backoff_runtime: Vec<u64>,
}

impl Default for RetrySettings {
    fn default() -> Self {
        Self {
            max_retry: 2,
            backoff_connection: vec![5, 15, 45],
            backoff_runtime: vec![3, 3, 3],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExecutionSettings {
    /// 先読み投入数 0〜3 (SPEC §6.5)
    pub lookahead: u32,
    /// ジョブの失敗が確定したら後続を中止する。`false` ならそのジョブだけ飛ばして続ける
    pub stop_on_failure: bool,
}

impl Default for ExecutionSettings {
    fn default() -> Self {
        Self {
            lookahead: 0,
            stop_on_failure: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PathSettings {
    /// テンプレート格納先。`None` なら `<appdata>/templates`
    pub templates_dir: Option<String>,
    /// Windows パスの `\` を `/` に正規化する (SPEC §5.3)
    pub normalize_separator: bool,
}

impl Default for PathSettings {
    fn default() -> Self {
        Self {
            templates_dir: None,
            normalize_separator: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchSettings {
    /// バッチ生成の警告しきい値 (SPEC §9.2)
    pub max_generate: usize,
}

impl Default for BatchSettings {
    fn default() -> Self {
        Self { max_generate: 500 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiSettings {
    /// 既定で実行完了ジョブを非表示にする (SPEC §8.2)
    pub hide_completed_by_default: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            hide_completed_by_default: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchMode {
    /// 自動では起動しない
    Off,
    /// ジョブの実行時に、動いていなければ起動する
    #[default]
    OnRun,
    /// アプリの起動時に起動し、アイドル中に落ちても起動し直す
    OnAppStart,
}

/// ローカルの ComfyUI の自動起動 (SPEC §3.6)。`program` が空なら無効。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LaunchSettings {
    pub mode: LaunchMode,
    pub program: String,
    /// `.bat` に書くのと同じ形の引数
    pub args: String,
    pub working_dir: String,
    /// 起動してから応答するまで待つ上限。カスタムノードが多いと数分かかる。
    pub ready_timeout_sec: u64,
    /// 10 分間に許す再起動の回数
    pub max_restarts: u32,
    /// 使用済みの ComfyUI を、次のジョブの前に起動し直す
    pub restart_each_job: bool,
    /// アプリを閉じるとき、起動した ComfyUI が使われていなければ止める
    pub stop_on_exit: bool,
}

impl Default for LaunchSettings {
    fn default() -> Self {
        Self {
            mode: LaunchMode::default(),
            program: String::new(),
            args: String::new(),
            working_dir: String::new(),
            ready_timeout_sec: 300,
            max_restarts: 5,
            restart_each_job: false,
            stop_on_exit: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub comfyui: ComfyUiSettings,
    pub launch: LaunchSettings,
    pub polling: PollingSettings,
    pub retry: RetrySettings,
    pub execution: ExecutionSettings,
    pub paths: PathSettings,
    pub batch: BatchSettings,
    pub ui: UiSettings,
}

impl Settings {
    /// 末尾スラッシュを除いたベース URL。
    pub fn normalized_base_url(&self) -> String {
        self.comfyui.base_url.trim_end_matches('/').to_string()
    }

    /// 実効のテンプレートディレクトリ。
    pub fn templates_dir(&self, app_data_dir: &Path) -> PathBuf {
        match &self.paths.templates_dir {
            Some(d) if !d.trim().is_empty() => PathBuf::from(d),
            _ => app_data_dir.join("templates"),
        }
    }

    /// 失敗分類に応じたバックオフ秒数を返す。
    /// 試行回数が配列長を超えた場合は最後の値を繰り返す。
    pub fn backoff_secs(&self, kind: crate::model::FailureKind, attempt: usize) -> u64 {
        let table = match kind {
            crate::model::FailureKind::Runtime => &self.retry.backoff_runtime,
            _ => &self.retry.backoff_connection,
        };
        if table.is_empty() {
            return 5;
        }
        let idx = attempt.saturating_sub(1).min(table.len() - 1);
        table[idx]
    }
}

pub fn settings_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("settings.json")
}

pub fn load(app_data_dir: &Path) -> Settings {
    let path = settings_path(app_data_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("settings.json の読み込みに失敗したため既定値を使用します: {e}");
                Settings::default()
            }
        },
        Err(_) => Settings::default(),
    }
}

pub fn save(app_data_dir: &Path, settings: &Settings) -> Result<()> {
    std::fs::create_dir_all(app_data_dir)?;
    let path = settings_path(app_data_dir);
    let text = serde_json::to_string_pretty(settings)?;
    std::fs::write(path, text)?;
    Ok(())
}
