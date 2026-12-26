//! ジョブ実行エンジン (SPEC §6)。
//!
//! 単一のワーカータスクが実行キューを順に処理する。ComfyUI 側にも待ち行列が
//! あるため、`lookahead` の分だけ先行投入して GPU のアイドルを減らせる (SPEC §6.5)。

use crate::comfy::{ComfyClient, ComfyEvent};
use crate::error::AppError;
use crate::launcher::{self, Liveness};
use crate::model::*;
use crate::settings::Settings;
use crate::state::AppState;
use crate::{resolve, util};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, Notify};

/// 連続して何回 HTTP エラーが続いたら接続断とみなすか。
const MAX_CONSECUTIVE_HTTP_ERRORS: u32 = 5;
/// 自動起動が有効なときの回数。ポートが閉じたことも確かめるので早めに見切れる。
const MAX_HTTP_ERRORS_BEFORE_RELAUNCH: u32 = 2;
/// 履歴にもキューにも現れない状態がこの時間続いたら見失ったとみなす。
const MISSING_GRACE: Duration = Duration::from_secs(15);
/// WS で実行エラーを受けてから履歴の更新を待つ猶予。
const ERROR_SETTLE: Duration = Duration::from_secs(5);
/// 打ち切った Meta Batch が ComfyUI から消えるのを待つ上限。
const ABANDON_TIMEOUT: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// Runner（フロントエンドから触る側）
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct Runner {
    inner: Arc<Inner>,
}

struct Inner {
    wake: mpsc::UnboundedSender<()>,
    queue: StdMutex<VecDeque<String>>,
    /// 起動時復元で「既に投入済み」と判明したジョブ (SPEC §7.1)
    resume: StdMutex<VecDeque<Inflight>>,
    active: StdMutex<Vec<String>>,
    running: AtomicBool,
    stopping: AtomicBool,
    cancelled: AtomicBool,
    /// 実行中ジョブの中断要求。Meta Batch の反復の切れ目で効かせるために覚えておく。
    interrupt_requested: AtomicBool,
    cancel_notify: Notify,
}

#[derive(Debug, Clone)]
pub struct Inflight {
    pub job_id: String,
    pub prompt_id: String,
    pub attempt: i64,
    /// Meta Batch を含むジョブだけが持つ、反復をまたいで不変の目印 (SPEC §3.5)
    pub run_tag: Option<String>,
}

impl Inflight {
    fn new(job: &Job, prompt_id: String) -> Self {
        Inflight {
            job_id: job.id.clone(),
            prompt_id,
            attempt: job.attempt,
            run_tag: run_tag(job),
        }
    }
}

/// 自分自身を再投入するワークフロー（VHS の Meta Batch Manager）なら目印を返す。
///
/// 保存済みの項目だけから決まるので、アプリを再起動しても同じ値になる。
/// 再実行では `started_at` が、リトライでは `attempt` が変わるので、
/// 以前の実行の残骸とは混ざらない。
fn run_tag(job: &Job) -> Option<String> {
    let requeues = job
        .resolved_prompt
        .as_ref()?
        .as_object()?
        .values()
        .any(|n| n.get("class_type").and_then(|c| c.as_str()) == Some("VHS_BatchManager"));
    if !requeues {
        return None;
    }
    let started_at = job.started_at.as_deref()?;
    Some(format!("{}/{started_at}/{}", job.id, job.attempt))
}

impl Runner {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<()>) {
        let (wake, rx) = mpsc::unbounded_channel();
        let runner = Runner {
            inner: Arc::new(Inner {
                wake,
                queue: StdMutex::new(VecDeque::new()),
                resume: StdMutex::new(VecDeque::new()),
                active: StdMutex::new(Vec::new()),
                running: AtomicBool::new(false),
                stopping: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
                interrupt_requested: AtomicBool::new(false),
                cancel_notify: Notify::new(),
            }),
        };
        (runner, rx)
    }

    /// 実行キューの末尾にジョブを積む。既にキュー内にあるものは無視する。
    pub fn enqueue(&self, ids: Vec<String>) -> usize {
        let mut added = 0;
        {
            let mut q = self.inner.queue.lock().unwrap();
            let active = self.inner.active.lock().unwrap();
            for id in ids {
                if q.contains(&id) || active.contains(&id) {
                    continue;
                }
                q.push_back(id);
                added += 1;
            }
        }
        if added > 0 {
            // 新しい仕事が来たので停止要求は解除する
            self.inner.stopping.store(false, Ordering::SeqCst);
            self.inner.cancelled.store(false, Ordering::SeqCst);
            let _ = self.inner.wake.send(());
        }
        added
    }

    pub fn push_resume(&self, items: Vec<Inflight>) {
        if items.is_empty() {
            return;
        }
        {
            let mut r = self.inner.resume.lock().unwrap();
            for i in items {
                r.push_back(i);
            }
        }
        let _ = self.inner.wake.send(());
    }

    /// 「今のジョブを終えて停止」(SPEC §6.6)
    pub fn stop_graceful(&self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
        self.inner.queue.lock().unwrap().clear();
    }

    /// 「即座に停止」。待機中のジョブも打ち切る。
    pub fn stop_immediate(&self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
        self.inner.cancelled.store(true, Ordering::SeqCst);
        self.inner.queue.lock().unwrap().clear();
        self.inner.cancel_notify.notify_waiters();
    }

    /// 実行中の 1 ジョブの中断を要求する (SPEC §6.6)
    pub fn request_interrupt(&self) {
        self.inner.interrupt_requested.store(true, Ordering::SeqCst);
    }

    pub fn remove_from_queue(&self, ids: &[String]) {
        let mut q = self.inner.queue.lock().unwrap();
        q.retain(|id| !ids.contains(id));
    }

    pub fn status(&self) -> QueueStatus {
        QueueStatus {
            active: self.inner.active.lock().unwrap().clone(),
            queued: self.inner.queue.lock().unwrap().iter().cloned().collect(),
            running: self.inner.running.load(Ordering::SeqCst),
            stopping: self.inner.stopping.load(Ordering::SeqCst),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.inner.running.load(Ordering::SeqCst)
    }

    fn pop_front(&self) -> Option<String> {
        self.inner.queue.lock().unwrap().pop_front()
    }

    fn take_resume(&self) -> Vec<Inflight> {
        self.inner.resume.lock().unwrap().drain(..).collect()
    }

    fn queue_len(&self) -> usize {
        self.inner.queue.lock().unwrap().len()
    }

    fn set_active(&self, ids: Vec<String>) {
        *self.inner.active.lock().unwrap() = ids;
    }

    fn is_stopping(&self) -> bool {
        self.inner.stopping.load(Ordering::SeqCst)
    }

    fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    async fn wait_cancel(&self) {
        if self.is_cancelled() {
            return;
        }
        self.inner.cancel_notify.notified().await;
    }
}

// ---------------------------------------------------------------------------
// ワーカー
// ---------------------------------------------------------------------------

pub async fn worker(state: Arc<AppState>, mut wake: mpsc::UnboundedReceiver<()>) {
    loop {
        let idle =
            state.runner.queue_len() == 0 && state.runner.inner.resume.lock().unwrap().is_empty();
        if idle && wake.recv().await.is_none() {
            return;
        }
        // 溜まった wake を捨てる（キュー自体が真実の情報源）
        while wake.try_recv().is_ok() {}

        state.runner.inner.running.store(true, Ordering::SeqCst);
        state.emit_queue();

        run_batch(&state).await;

        state.runner.inner.running.store(false, Ordering::SeqCst);
        state.runner.inner.stopping.store(false, Ordering::SeqCst);
        state.runner.inner.cancelled.store(false, Ordering::SeqCst);
        state.runner.set_active(Vec::new());
        state.emit_queue();
    }
}

async fn run_batch(state: &Arc<AppState>) {
    let mut inflight: VecDeque<Inflight> = state.runner.take_resume().into();
    state.supervisor.reset();

    loop {
        let settings = state.settings_snapshot().await;
        // ジョブごとに起動し直すなら、先に投入しておくことはできない
        let capacity = if launcher::restarts_each_job(&settings) {
            1
        } else {
            1 + settings.execution.lookahead as usize
        };

        // --- 補充（先読み投入 SPEC §6.5）--------------------------------
        while inflight.len() < capacity && !state.runner.is_stopping() {
            let Some(job_id) = state.runner.pop_front() else {
                break;
            };
            sync_active(state, &inflight, Some(&job_id));

            if !comfy_ready(state, &job_id).await {
                sync_active(state, &inflight, None);
                continue;
            }
            match submit(state, &job_id, 0, &settings).await {
                Ok(inf) => inflight.push_back(inf),
                Err((kind, msg)) => {
                    if kind.is_retryable() {
                        // 投入時点の接続エラー。バックオフして同じジョブを再試行する。
                        match retry_submit(state, &job_id, 0, kind, &msg, &settings).await {
                            Some(inf) => inflight.push_back(inf),
                            None => {
                                stop_after_failure(state).await;
                            }
                        }
                    } else {
                        finalize_failure(state, &job_id, kind, &msg).await;
                        stop_after_failure(state).await;
                    }
                }
            }
            sync_active(state, &inflight, None);
        }

        // --- 先頭の完了を待つ --------------------------------------------
        let Some(mut front) = inflight.pop_front() else {
            break;
        };
        sync_active(state, &inflight, Some(&front.job_id));

        let failed = loop {
            let outcome = wait_for_completion(state, &mut front, &settings).await;
            if !matches!(outcome, WaitOutcome::Success { .. }) {
                abandon_run(state, &front).await;
            }
            match outcome {
                WaitOutcome::Success { outputs } => {
                    finalize_success(state, &front.job_id, outputs).await;
                    break false;
                }
                WaitOutcome::Interrupted => {
                    revert_to_pending(state, &front.job_id, "利用者により中断されました").await;
                    break false;
                }
                WaitOutcome::Cancelled => {
                    revert_to_pending(state, &front.job_id, "実行が停止されました").await;
                    cancel_inflight(state, &mut inflight).await;
                    return;
                }
                WaitOutcome::Failure { kind, message } => {
                    let max_retry = current_max_retry(state, &front.job_id, &settings);
                    if kind.is_retryable() && front.attempt < max_retry {
                        match retry_submit(
                            state,
                            &front.job_id,
                            front.attempt,
                            kind,
                            &message,
                            &settings,
                        )
                        .await
                        {
                            Some(next) => {
                                front = next;
                                continue;
                            }
                            None => break true,
                        }
                    }
                    finalize_failure(state, &front.job_id, kind, &message).await;
                    break true;
                }
            }
        };

        if failed && stop_after_failure(state).await {
            cancel_inflight(state, &mut inflight).await;
            break;
        }

        if state.runner.is_cancelled() {
            cancel_inflight(state, &mut inflight).await;
            break;
        }
        if state.runner.is_stopping() && inflight.is_empty() {
            break;
        }
        if inflight.is_empty() && state.runner.queue_len() == 0 {
            break;
        }
    }

    sync_active(state, &VecDeque::new(), None);
}

/// ジョブの失敗が確定したあと、設定に従って後続を中止する。中止したら `true`。
///
/// 長いジョブの実行中に選び直せるよう、開始時ではなくこの時点の設定を見る。
async fn stop_after_failure(state: &Arc<AppState>) -> bool {
    if !state.settings_snapshot().await.execution.stop_on_failure {
        return false;
    }
    // 利用者の停止操作や起動失敗で既に止まるときは、理由を上書きしない
    if !state.runner.is_stopping() {
        state.log(
            None,
            0,
            "warn",
            "ジョブが失敗したため後続の実行を中止しました。残りは未実行のままです",
        );
    }
    state.runner.stop_graceful();
    true
}

fn sync_active(state: &Arc<AppState>, inflight: &VecDeque<Inflight>, extra: Option<&str>) {
    let mut ids: Vec<String> = inflight.iter().map(|i| i.job_id.clone()).collect();
    if let Some(e) = extra {
        if !ids.iter().any(|i| i == e) {
            ids.insert(0, e.to_string());
        }
    }
    state.runner.set_active(ids);
    state.emit_queue();
}

/// 先読み投入済みで未完了のジョブを ComfyUI のキューから取り消し、未実行に戻す。
async fn cancel_inflight(state: &Arc<AppState>, inflight: &mut VecDeque<Inflight>) {
    if inflight.is_empty() {
        return;
    }
    let prompt_ids: Vec<String> = inflight.iter().map(|i| i.prompt_id.clone()).collect();
    if let Ok(client) = state.client().await {
        if let Err(e) = client.delete_from_queue(&prompt_ids).await {
            log::warn!("キューからの取り消しに失敗: {e}");
        }
    }
    for inf in inflight.drain(..) {
        revert_to_pending(state, &inf.job_id, "後続の実行が中止されました").await;
    }
}

/// 打ち切った Meta Batch の続きを ComfyUI に残さない (SPEC §3.5)。
///
/// 中断や失敗の時点で次の反復が再投入済みのことがあり、放っておくと勝手に走り続ける。
/// 実行中のものが止まる直前に再投入することもあるので、消えたのを見届ける。
async fn abandon_run(state: &Arc<AppState>, inflight: &Inflight) {
    let Some(tag) = inflight.run_tag.as_deref() else {
        return;
    };
    let Ok(client) = state.client().await else {
        return;
    };
    let deadline = Instant::now() + ABANDON_TIMEOUT;
    loop {
        let queue = match client.queue().await {
            Ok(q) => q,
            Err(e) => {
                log::warn!("Meta Batch の続きを確認できません: {e}");
                return;
            }
        };
        let running = queue.running.iter().find(|p| p.has_tag(tag));
        let pending: Vec<String> = queue
            .pending
            .iter()
            .filter(|p| p.has_tag(tag))
            .map(|p| p.prompt_id.clone())
            .collect();
        if running.is_none() && pending.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            state.log(
                Some(&inflight.job_id),
                inflight.attempt,
                "warn",
                "Meta Batch の続きを止めきれませんでした。ComfyUI のキューを確認してください。",
            );
            return;
        }
        if let Err(e) = client.delete_from_queue(&pending).await {
            log::warn!("Meta Batch の続きの取り消しに失敗: {e}");
        }
        if let Some(p) = running {
            if let Err(e) = client.interrupt_prompt(&p.prompt_id).await {
                log::warn!("Meta Batch の続きの中断に失敗: {e}");
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn current_max_retry(state: &Arc<AppState>, job_id: &str, settings: &Settings) -> i64 {
    state
        .db
        .get_job(job_id)
        .ok()
        .flatten()
        .map(|j| j.max_retry)
        .unwrap_or(settings.retry.max_retry)
}

/// 投入の前に ComfyUI が使えるのを待つ。必要なら起動する (SPEC §3.6)。
///
/// 起動の待ち時間はリトライに数えない。起動できないときはジョブのせいではないので、
/// 失敗にせず未実行に戻し、連続実行を止める。戻り値が `false` なら投入してはならない。
async fn comfy_ready(state: &Arc<AppState>, job_id: &str) -> bool {
    let ready = async {
        launcher::stop_if_used(state, job_id).await;
        launcher::ensure_ready(state, false).await
    };
    tokio::select! {
        r = ready => match r {
            Ok(()) => true,
            Err(e) => {
                revert_to_pending(state, job_id, &e.to_string()).await;
                state.log(
                    None,
                    0,
                    "error",
                    &format!("ComfyUI を起動できないため実行を中止します: {e}"),
                );
                state.runner.stop_graceful();
                false
            }
        },
        _ = state.runner.wait_cancel() => {
            revert_to_pending(state, job_id, "実行が停止されました").await;
            false
        }
    }
}

/// HTTP の失敗を数え、監視を打ち切るべきなら結果を返す。
async fn on_http_error(
    state: &Arc<AppState>,
    http_errors: &mut u32,
    message: String,
) -> Option<WaitOutcome> {
    if let Liveness::Dead(code) = state.supervisor.liveness() {
        return Some(WaitOutcome::Failure {
            kind: FailureKind::Connection,
            message: launcher::exit_message(code),
        });
    }
    // 動いているのに再投入すると、同じジョブが二重に走ってしまう
    if launcher::still_occupied(state).await {
        *http_errors = 0;
        return None;
    }
    *http_errors += 1;
    let limit = if launcher::is_enabled(&state.settings_snapshot().await) {
        MAX_HTTP_ERRORS_BEFORE_RELAUNCH
    } else {
        MAX_CONSECUTIVE_HTTP_ERRORS
    };
    (*http_errors >= limit).then_some(WaitOutcome::Failure {
        kind: FailureKind::Connection,
        message,
    })
}

/// バックオフしてから再投入する (SPEC §6.4)。
async fn retry_submit(
    state: &Arc<AppState>,
    job_id: &str,
    attempt: i64,
    kind: FailureKind,
    message: &str,
    settings: &Settings,
) -> Option<Inflight> {
    let max_retry = current_max_retry(state, job_id, settings);
    let mut attempt = attempt;

    loop {
        if attempt >= max_retry {
            finalize_failure(state, job_id, kind, message).await;
            return None;
        }
        attempt += 1;
        let wait = settings.backoff_secs(kind, attempt as usize);
        state.log(
            Some(job_id),
            attempt,
            "warn",
            &format!("{message}\n{wait} 秒後にリトライします（{attempt}/{max_retry}）"),
        );

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
            _ = state.runner.wait_cancel() => {
                revert_to_pending(state, job_id, "実行が停止されました").await;
                return None;
            }
        }

        if !comfy_ready(state, job_id).await {
            return None;
        }
        match submit(state, job_id, attempt, settings).await {
            Ok(inf) => return Some(inf),
            Err((k, m)) if k.is_retryable() => {
                // さらに失敗。次のループでバックオフを伸ばして再試行する。
                state.log(Some(job_id), attempt, "warn", &m);
                continue;
            }
            Err((k, m)) => {
                finalize_failure(state, job_id, k, &m).await;
                return None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 投入 (SPEC §6.3)
// ---------------------------------------------------------------------------

async fn submit(
    state: &Arc<AppState>,
    job_id: &str,
    attempt: i64,
    settings: &Settings,
) -> Result<Inflight, (FailureKind, String)> {
    let mut job = match state.db.get_job(job_id) {
        Ok(Some(j)) => j,
        Ok(None) => {
            return Err((
                FailureKind::Validation,
                format!("ジョブ {job_id} が見つかりません"),
            ))
        }
        Err(e) => return Err((FailureKind::Validation, e.to_string())),
    };

    let tpl = match state.db.get_template_snapshot(job_id) {
        Ok(t) => t,
        Err(e) => return Err((FailureKind::Validation, e.to_string())),
    };

    // 同じジョブのリトライでは入力を変えない (SPEC §6.4)。
    // 初回に確定した値を使い回すので、`random` シードでも再試行は同じ絵になる。
    // 逆に再実行（attempt が 0 に戻る）では指定から解決し直し、再抽選される。
    let input_values = match (attempt, &job.resolved_values) {
        (a, Some(resolved)) if a > 0 => resolved.clone(),
        _ => job.param_values.clone(),
    };

    // 1. 検証（ここで弾いたものはリトライしない）
    if let Err(e) = resolve::validate(&tpl, &input_values) {
        return Err((FailureKind::Validation, e.to_string()));
    }

    // 2. comfyInputFile のアップロード
    let client = match state.client().await {
        Ok(c) => c,
        Err(e) => return Err((FailureKind::Connection, e.to_string())),
    };
    let uploads = match upload_inputs(state, &client, &tpl, &input_values).await {
        Ok(u) => u,
        Err((k, m)) => return Err((k, m)),
    };

    // 3. 解決済みプロンプトの生成
    let (prompt, effective) = match resolve::resolve(&tpl, &input_values, settings, &uploads) {
        Ok(v) => v,
        Err(e) => return Err((FailureKind::Validation, e.to_string())),
    };

    // 指定 (`param_values`) は書き換えず、確定値を別に記録する。
    job.resolved_values = Some(effective);
    job.resolved_prompt = Some(prompt.clone());
    job.state = JobState::Running;
    job.result = None;
    job.failure_kind = None;
    job.error_message = None;
    job.attempt = attempt;
    job.client_id = Some(state.client_id.clone());
    job.prompt_id = None;
    job.updated_at = util::now_iso();
    if attempt == 0 || job.started_at.is_none() {
        job.started_at = Some(util::now_iso());
    }
    job.finished_at = None;
    job.duration_ms = None;
    let _ = state.db.update_job(&job);
    state.emit_job(&job);

    // 4. 投入
    let tag = run_tag(&job);
    match client
        .queue_prompt(&prompt, &state.client_id, tag.as_deref())
        .await
    {
        Ok(prompt_id) => {
            job.prompt_id = Some(prompt_id.clone());
            job.updated_at = util::now_iso();
            let _ = state.db.update_job(&job);
            state.emit_job(&job);
            state.log(
                Some(job_id),
                attempt,
                "info",
                &format!("ComfyUI に投入しました (prompt_id={prompt_id})"),
            );
            Ok(Inflight::new(&job, prompt_id))
        }
        Err(AppError::Validation(msg)) => Err((FailureKind::Validation, msg)),
        Err(e) => Err((FailureKind::Connection, e.to_string())),
    }
}

/// `comfyInputFile` 型のローカルファイルを ComfyUI の input/ に送る (SPEC §5.3)。
/// 同一内容のファイルはハッシュで判定して再送しない。
async fn upload_inputs(
    state: &Arc<AppState>,
    client: &ComfyClient,
    tpl: &JobTemplate,
    values: &ParamValues,
) -> Result<BTreeMap<String, String>, (FailureKind, String)> {
    let pending = resolve::pending_uploads(tpl, values);
    let mut out = BTreeMap::new();

    for (param_id, path) in pending {
        let p = std::path::Path::new(&path);
        let bytes = match tokio::fs::read(p).await {
            Ok(b) => b,
            Err(e) => {
                return Err((
                    FailureKind::Validation,
                    format!("入力ファイルを読めません: {path} ({e})"),
                ))
            }
        };
        let hash = format!("{:x}", Sha256::digest(&bytes));

        if let Ok(Some((name, subfolder))) = state.db.get_upload(&hash, client.base_url()) {
            out.insert(param_id, join_subfolder(&subfolder, &name));
            continue;
        }

        match client.upload_input_file(p).await {
            Ok((name, subfolder)) => {
                let _ = state
                    .db
                    .put_upload(&hash, client.base_url(), &name, &subfolder);
                out.insert(param_id, join_subfolder(&subfolder, &name));
            }
            Err(e) => return Err((FailureKind::Connection, e.to_string())),
        }
    }
    Ok(out)
}

fn join_subfolder(subfolder: &str, name: &str) -> String {
    if subfolder.trim().is_empty() {
        name.to_string()
    } else {
        format!("{}/{}", subfolder.trim_end_matches('/'), name)
    }
}

// ---------------------------------------------------------------------------
// 完了待ち (SPEC §3.3)
// ---------------------------------------------------------------------------

enum WaitOutcome {
    Success {
        outputs: Value,
    },
    Failure {
        kind: FailureKind,
        message: String,
    },
    Interrupted,
    /// アプリ側からの即時停止
    Cancelled,
}

async fn wait_for_completion(
    state: &Arc<AppState>,
    inflight: &mut Inflight,
    settings: &Settings,
) -> WaitOutcome {
    // Meta Batch では反復ごとに変わる (SPEC §3.5)
    let mut prompt_id = inflight.prompt_id.clone();
    let mut following = false;
    state
        .runner
        .inner
        .interrupt_requested
        .store(false, Ordering::SeqCst);
    let mut ws_rx = state.ws_subscribe().await;
    let mut ticker = tokio::time::interval(Duration::from_millis(
        settings.polling.history_interval_ms.max(250),
    ));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut ws_error: Option<String> = None;
    let mut error_seen_at: Option<Instant> = None;
    let mut missing_since: Option<Instant> = None;
    let mut http_errors: u32 = 0;

    loop {
        if state.runner.is_cancelled() {
            return WaitOutcome::Cancelled;
        }

        // WS は低遅延通知。判定そのものは必ず /history で行う。
        tokio::select! {
            _ = ticker.tick() => {}
            _ = state.runner.wait_cancel() => return WaitOutcome::Cancelled,
            ev = next_ws(&mut ws_rx) => {
                match ev {
                    ComfyEvent::Progress { prompt_id: pid, node, value, max } => {
                        if pid.as_deref() == Some(prompt_id.as_str()) {
                            state.emit_progress(ProgressEvent {
                                job_id: inflight.job_id.clone(),
                                value, max, node,
                            });
                        }
                        continue;
                    }
                    ComfyEvent::ExecutionError { prompt_id: pid, message } => {
                        if pid.as_deref() == Some(prompt_id.as_str()) {
                            state.log(Some(&inflight.job_id), inflight.attempt, "error", &message);
                            ws_error = Some(message);
                            error_seen_at = Some(Instant::now());
                        } else {
                            continue;
                        }
                    }
                    ComfyEvent::ExecutionInterrupted { prompt_id: pid } => {
                        if pid.as_deref() == Some(prompt_id.as_str()) {
                            return WaitOutcome::Interrupted;
                        }
                        continue;
                    }
                    ComfyEvent::Executing { prompt_id: pid, node } => {
                        // node が None になったら当該 prompt の実行終了
                        if pid.as_deref() != Some(prompt_id.as_str()) || node.is_some() {
                            continue;
                        }
                    }
                    ComfyEvent::ExecutionSuccess { prompt_id: pid } => {
                        if pid.as_deref() != Some(prompt_id.as_str()) { continue; }
                    }
                    _ => continue,
                }
                // 完了らしきイベントを受けた。履歴が書かれるのを少しだけ待つ。
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }

        let client = match state.client().await {
            Ok(c) => c,
            Err(e) => {
                if let Some(o) = on_http_error(state, &mut http_errors, e.to_string()).await {
                    return o;
                }
                continue;
            }
        };

        match client.history(&prompt_id).await {
            Ok(Some(entry)) => {
                // Meta Batch の途中の反復。成功していてもジョブとしては続いている。
                if entry.is_success() && entry.has_unfinished_batch() {
                    if state
                        .runner
                        .inner
                        .interrupt_requested
                        .load(Ordering::SeqCst)
                    {
                        // 反復の終わり際の中断は ComfyUI 側で空振りするので、ここで止める
                        return WaitOutcome::Interrupted;
                    }
                    let found = match inflight.run_tag.as_deref() {
                        Some(tag) => client.find_successor(&entry, tag).await,
                        None => Ok(None),
                    };
                    match found {
                        Ok(Some(next)) => {
                            http_errors = 0;
                            missing_since = None;
                            if !following {
                                following = true;
                                state.log(
                                    Some(&inflight.job_id),
                                    inflight.attempt,
                                    "info",
                                    "Meta Batch の反復を検出しました。最後の反復まで追跡します",
                                );
                            }
                            follow(state, inflight, &next);
                            prompt_id = next;
                            // 次の反復も既に終わっているかもしれないので、すぐ確かめる
                            ticker.reset_immediately();
                        }
                        Ok(None) => {
                            http_errors = 0;
                            let since = missing_since.get_or_insert_with(Instant::now);
                            if since.elapsed() > MISSING_GRACE {
                                return WaitOutcome::Failure {
                                    kind: FailureKind::Unknown,
                                    message: "Meta Batch の途中ですが、次の反復が ComfyUI に\
                                              見つかりません。キューから削除された可能性があります。"
                                        .into(),
                                };
                            }
                        }
                        Err(e) => {
                            if let Some(o) =
                                on_http_error(state, &mut http_errors, e.to_string()).await
                            {
                                return o;
                            }
                        }
                    }
                    continue;
                }

                http_errors = 0;
                missing_since = None;
                if entry.is_finished() {
                    if entry.is_interrupted() {
                        return WaitOutcome::Interrupted;
                    }
                    return if entry.is_success() {
                        WaitOutcome::Success {
                            outputs: entry.outputs,
                        }
                    } else {
                        WaitOutcome::Failure {
                            kind: FailureKind::Runtime,
                            message: entry
                                .error_summary()
                                .or_else(|| ws_error.clone())
                                .unwrap_or_else(|| "実行に失敗しました".into()),
                        }
                    };
                }
                if let Some(t) = error_seen_at {
                    if t.elapsed() > ERROR_SETTLE {
                        return WaitOutcome::Failure {
                            kind: FailureKind::Runtime,
                            message: ws_error
                                .clone()
                                .unwrap_or_else(|| "実行に失敗しました".into()),
                        };
                    }
                }
            }
            Ok(None) => {
                http_errors = 0;
                // 履歴にない。キューに居るなら実行待ち。
                match client.queue().await {
                    Ok(q) if q.contains(&prompt_id) => {
                        missing_since = None;
                    }
                    Ok(_) => {
                        if let Some(msg) = ws_error.clone() {
                            if error_seen_at
                                .map(|t| t.elapsed() > ERROR_SETTLE)
                                .unwrap_or(false)
                            {
                                return WaitOutcome::Failure {
                                    kind: FailureKind::Runtime,
                                    message: msg,
                                };
                            }
                        }
                        let since = missing_since.get_or_insert_with(Instant::now);
                        if since.elapsed() > MISSING_GRACE {
                            return WaitOutcome::Failure {
                                kind: FailureKind::Unknown,
                                message: "ComfyUI のキューにも履歴にも存在しません。\
                                          ComfyUI が再起動した可能性があります。"
                                    .into(),
                            };
                        }
                    }
                    Err(e) => {
                        if let Some(o) = on_http_error(state, &mut http_errors, e.to_string()).await
                        {
                            return o;
                        }
                    }
                }
            }
            Err(e) => {
                let message = format!("ComfyUI との通信が続けて失敗しました: {e}");
                if let Some(o) = on_http_error(state, &mut http_errors, message).await {
                    return o;
                }
            }
        }
    }
}

/// 監視対象を次の反復へ移す。再起動後もそこから再開できるよう DB にも残す。
fn follow(state: &Arc<AppState>, inflight: &mut Inflight, next: &str) {
    inflight.prompt_id = next.to_string();
    if let Ok(Some(mut job)) = state.db.get_job(&inflight.job_id) {
        job.prompt_id = Some(next.to_string());
        job.updated_at = util::now_iso();
        let _ = state.db.update_job(&job);
        state.emit_job(&job);
    }
}

/// WS 受信の待受。購読が無い／閉じている場合は永久に保留し、
/// ポーリング側のみで判定を続ける。
async fn next_ws(rx: &mut Option<broadcast::Receiver<ComfyEvent>>) -> ComfyEvent {
    loop {
        match rx.as_mut() {
            None => std::future::pending::<()>().await,
            Some(r) => match r.recv().await {
                Ok(ev) => return ev,
                // 取りこぼしはポーリングが埋めるので握りつぶす
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => *rx = None,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// 状態の確定
// ---------------------------------------------------------------------------

async fn finalize_success(state: &Arc<AppState>, job_id: &str, outputs: Value) {
    let Ok(Some(mut job)) = state.db.get_job(job_id) else {
        return;
    };
    let now = util::now_iso();
    job.state = JobState::Completed;
    job.result = Some(JobResult::Success);
    job.failure_kind = None;
    job.error_message = None;
    job.outputs = Some(outputs);
    job.duration_ms = duration_ms(&job.started_at, &now);
    job.finished_at = Some(now.clone());
    job.updated_at = now;
    let _ = state.db.update_job(&job);
    state.log(Some(job_id), job.attempt, "info", "成功しました");
    state.emit_job(&job);
}

async fn finalize_failure(state: &Arc<AppState>, job_id: &str, kind: FailureKind, message: &str) {
    let Ok(Some(mut job)) = state.db.get_job(job_id) else {
        return;
    };
    let now = util::now_iso();
    job.state = JobState::Completed;
    job.result = Some(JobResult::Failure);
    job.failure_kind = Some(kind);
    job.error_message = Some(message.to_string());
    job.duration_ms = duration_ms(&job.started_at, &now);
    job.finished_at = Some(now.clone());
    job.updated_at = now;
    let _ = state.db.update_job(&job);
    state.log(
        Some(job_id),
        job.attempt,
        "error",
        &format!("[{}] {message}", kind.as_str()),
    );
    state.emit_job(&job);
}

/// 中断・停止されたジョブは「実行完了」にせず未実行へ戻す (SPEC §6.6)。
pub async fn revert_to_pending(state: &Arc<AppState>, job_id: &str, message: &str) {
    let Ok(Some(mut job)) = state.db.get_job(job_id) else {
        return;
    };
    job.state = JobState::Pending;
    job.result = None;
    job.failure_kind = Some(FailureKind::Interrupted);
    job.error_message = Some(message.to_string());
    job.prompt_id = None;
    // 次の実行は attempt 0 からやり直すので、確定値も捨てて再抽選させる
    job.resolved_values = None;
    job.started_at = None;
    job.finished_at = None;
    job.duration_ms = None;
    job.updated_at = util::now_iso();
    let _ = state.db.update_job(&job);
    state.log(Some(job_id), job.attempt, "warn", message);
    state.emit_job(&job);
}

fn duration_ms(started_at: &Option<String>, finished_at: &str) -> Option<i64> {
    let s = util::parse_iso(started_at.as_deref()?)?;
    let f = util::parse_iso(finished_at)?;
    Some((f - s).num_milliseconds().max(0))
}

// ---------------------------------------------------------------------------
// 起動時の状態復元 (SPEC §7.1)
// ---------------------------------------------------------------------------

pub async fn recover_on_startup(state: &Arc<AppState>) {
    let Ok(ids) = state.db.job_ids_in_state(JobState::Running) else {
        return;
    };
    if ids.is_empty() {
        return;
    }
    state.log(
        None,
        0,
        "info",
        &format!("前回終了時に実行中だったジョブが {} 件あります", ids.len()),
    );

    // ComfyUI に繋がらなければ判定できないので、全て「要確認」にする。
    let client = match state.client().await {
        Ok(c) => Some(c),
        Err(e) => {
            state.log(
                None,
                0,
                "warn",
                &format!("ComfyUI に接続できないため状態を確認できません: {e}"),
            );
            None
        }
    };

    let queue = match &client {
        Some(c) => c.queue().await.ok(),
        None => None,
    };

    let mut resume: Vec<Inflight> = Vec::new();

    for id in ids {
        let Ok(Some(mut job)) = state.db.get_job(&id) else {
            continue;
        };

        // 投入前に落ちた場合は素直に未実行へ戻す
        let Some(prompt_id) = job.prompt_id.clone() else {
            job.state = JobState::Pending;
            job.started_at = None;
            job.updated_at = util::now_iso();
            let _ = state.db.update_job(&job);
            state.emit_job(&job);
            continue;
        };

        let Some(client) = &client else {
            mark_unknown(
                state,
                &mut job,
                "ComfyUI に接続できず状態を確認できませんでした",
            )
            .await;
            continue;
        };

        match client.history(&prompt_id).await {
            Ok(Some(entry)) if entry.is_success() && entry.has_unfinished_batch() => {
                // Meta Batch の途中。続きが残っていれば監視を再開し、反復を辿り直す。
                let next = match run_tag(&job) {
                    Some(tag) => client.find_successor(&entry, &tag).await.ok().flatten(),
                    None => None,
                };
                if next.is_some() {
                    resume.push(Inflight::new(&job, prompt_id));
                } else {
                    mark_unknown(
                        state,
                        &mut job,
                        "Meta Batch の途中で、次の反復が ComfyUI に見つかりません。\
                         出力を確認してください。",
                    )
                    .await;
                }
            }
            Ok(Some(entry)) if entry.is_finished() => {
                if entry.is_interrupted() {
                    revert_to_pending(state, &id, "ComfyUI 側で中断されました").await;
                } else if entry.is_success() {
                    finalize_success(state, &id, entry.outputs).await;
                } else {
                    finalize_failure(
                        state,
                        &id,
                        FailureKind::Runtime,
                        &entry
                            .error_summary()
                            .unwrap_or_else(|| "実行に失敗しました".into()),
                    )
                    .await;
                }
            }
            Ok(Some(_)) => {
                // 履歴にはあるが未完了。キューに居れば監視を再開する。
                if queue
                    .as_ref()
                    .map(|q| q.contains(&prompt_id))
                    .unwrap_or(false)
                {
                    resume.push(Inflight::new(&job, prompt_id));
                } else {
                    mark_unknown(state, &mut job, "実行が途中で終わった可能性があります").await;
                }
            }
            Ok(None) => {
                if queue
                    .as_ref()
                    .map(|q| q.contains(&prompt_id))
                    .unwrap_or(false)
                {
                    resume.push(Inflight::new(&job, prompt_id));
                } else {
                    // SPEC §7.2: 履歴が無いことは「未実行」を意味しない。
                    // 自動で未実行に戻すと既完了ジョブの再実行で出力を上書きしうるため、
                    // ここでは判断せず利用者に委ねる。
                    mark_unknown(
                        state,
                        &mut job,
                        "ComfyUI の履歴に記録がありません。ComfyUI が再起動した場合、\
                         実行済みでも履歴は失われます。出力を確認してください。",
                    )
                    .await;
                }
            }
            Err(e) => {
                mark_unknown(state, &mut job, &format!("状態を確認できません: {e}")).await;
            }
        }
    }

    if !resume.is_empty() {
        state.log(
            None,
            0,
            "info",
            &format!("{} 件のジョブの監視を再開します", resume.len()),
        );
        state.runner.push_resume(resume);
    }
    state.emit_jobs_invalidated();
}

async fn mark_unknown(state: &Arc<AppState>, job: &mut Job, message: &str) {
    job.state = JobState::Unknown;
    job.result = None;
    job.error_message = Some(message.to_string());
    job.updated_at = util::now_iso();
    let _ = state.db.update_job(job);
    state.log(Some(&job.id), job.attempt, "warn", message);
    state.emit_job(job);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn job(class_type: &str, attempt: i64) -> Job {
        serde_json::from_value(json!({
            "id": "j1", "name": "n", "templateId": "t", "templateName": "t",
            "paramValues": {}, "state": "running", "attempt": attempt,
            "maxRetry": 2, "priority": 0,
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
            "startedAt": "2026-01-01T00:00:00Z",
            "resolvedPrompt": {"2": {"class_type": class_type, "inputs": {}}},
        }))
        .unwrap()
    }

    #[test]
    fn only_meta_batch_jobs_are_tagged() {
        assert!(run_tag(&job("KSampler", 0)).is_none());
        assert!(run_tag(&job("VHS_BatchManager", 0)).is_some());
    }

    #[test]
    fn run_tag_is_stable_but_differs_per_attempt() {
        let tag = |attempt| run_tag(&job("VHS_BatchManager", attempt));
        assert_eq!(tag(0), tag(0));
        assert_ne!(tag(0), tag(1));
    }
}
