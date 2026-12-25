//! アプリ全体で共有する状態。

use crate::comfy::{ComfyClient, WsHandle};
use crate::db::Db;
use crate::error::Result;
use crate::launcher::{ProcessStatus, Supervisor, EV_PROCESS};
use crate::model::*;
use crate::runner::Runner;
use crate::settings::Settings;
use crate::util;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tokio::sync::{Mutex, RwLock};

pub struct AppState {
    pub app: AppHandle,
    pub db: Arc<Db>,
    pub app_data_dir: PathBuf,
    pub settings: RwLock<Settings>,
    client: RwLock<Option<ComfyClient>>,
    ws: Mutex<Option<WsHandle>>,
    /// このプロセスを表す client_id。
    /// `POST /prompt` と `/ws?clientId=` の両方で同じ値を使う必要がある (SPEC §3.3)。
    pub client_id: String,
    pub runner: Runner,
    pub supervisor: Supervisor,
}

impl AppState {
    pub fn new(
        app: AppHandle,
        db: Db,
        app_data_dir: PathBuf,
        settings: Settings,
        runner: Runner,
    ) -> Self {
        Self {
            app,
            db: Arc::new(db),
            app_data_dir,
            settings: RwLock::new(settings),
            client: RwLock::new(None),
            ws: Mutex::new(None),
            client_id: util::new_id(),
            runner,
            supervisor: Supervisor::default(),
        }
    }

    pub async fn settings_snapshot(&self) -> Settings {
        self.settings.read().await.clone()
    }

    pub async fn templates_dir(&self) -> PathBuf {
        self.settings.read().await.templates_dir(&self.app_data_dir)
    }

    /// 接続済みのクライアントを返す。未接続なら接続を試みる。
    pub async fn client(&self) -> Result<ComfyClient> {
        if let Some(c) = self.client.read().await.clone() {
            return Ok(c);
        }
        self.reconnect().await
    }

    /// 接続を張り直し、WebSocket 監視も再起動する。
    pub async fn reconnect(&self) -> Result<ComfyClient> {
        let settings = self.settings_snapshot().await;
        let client = ComfyClient::connect(&settings).await?;

        {
            let mut guard = self.client.write().await;
            *guard = Some(client.clone());
        }

        let ws_url = client.ws_url(&self.client_id);
        {
            let mut guard = self.ws.lock().await;
            if let Some(old) = guard.as_mut() {
                old.stop();
            }
            *guard = Some(WsHandle::spawn(ws_url));
        }

        self.emit_connection(true, None).await;
        Ok(client)
    }

    /// 接続情報を破棄する。設定変更時に呼ぶ。
    pub async fn disconnect(&self) {
        {
            let mut guard = self.client.write().await;
            *guard = None;
        }
        let mut guard = self.ws.lock().await;
        if let Some(ws) = guard.as_mut() {
            ws.stop();
        }
        *guard = None;
    }

    pub async fn ws_subscribe(
        &self,
    ) -> Option<tokio::sync::broadcast::Receiver<crate::comfy::ComfyEvent>> {
        self.ws.lock().await.as_ref().map(|w| w.subscribe())
    }

    pub async fn ws_connected(&self) -> bool {
        self.ws
            .lock()
            .await
            .as_ref()
            .map(|w| w.is_connected())
            .unwrap_or(false)
    }

    pub async fn current_prefix(&self) -> String {
        self.client
            .read()
            .await
            .as_ref()
            .map(|c| c.prefix().to_string())
            .unwrap_or_default()
    }

    // -----------------------------------------------------------------------
    // フロントエンドへの通知
    // -----------------------------------------------------------------------

    pub fn emit_job(&self, job: &Job) {
        let _ = self.app.emit(EV_JOB_UPDATED, job);
    }

    pub fn emit_jobs_invalidated(&self) {
        let _ = self.app.emit(EV_JOBS_INVALIDATED, ());
    }

    pub fn emit_queue(&self) {
        let _ = self.app.emit(EV_QUEUE_CHANGED, self.runner.status());
    }

    pub fn emit_process(&self, status: ProcessStatus) {
        let _ = self.app.emit(EV_PROCESS, status);
    }

    pub fn emit_progress(&self, ev: ProgressEvent) {
        let _ = self.app.emit(EV_PROGRESS, ev);
    }

    pub async fn emit_connection(&self, http_ok: bool, message: Option<String>) {
        let status = ConnectionStatus {
            http_ok,
            ws_ok: self.ws_connected().await,
            api_prefix: self.current_prefix().await,
            queue_remaining: None,
            message,
        };
        let _ = self.app.emit(EV_CONNECTION, status);
    }

    /// 実行ログを DB に残しつつ UI にも流す。
    pub fn log(&self, job_id: Option<&str>, attempt: i64, level: &str, message: &str) {
        if let Some(id) = job_id {
            if let Err(e) = self.db.append_log(id, attempt, level, message) {
                log::warn!("実行ログの保存に失敗: {e}");
            }
        }
        let _ = self.app.emit(
            EV_LOG,
            LogEvent {
                job_id: job_id.map(|s| s.to_string()),
                level: level.to_string(),
                message: message.to_string(),
                at: util::now_iso(),
            },
        );
    }
}
