//! フロントエンドから呼ばれる Tauri コマンド。
//!
//! 状態遷移と永続化はすべてここから下（コア側）が所有し、
//! フロントエンドは表示と入力に徹する。

use crate::batch::{self, BatchPreview, BatchRequest};
use crate::error::{AppError, Result};
use crate::exchange::{self, ImportOutcome, Incoming};
use crate::launcher::{self, LaunchCommand, ProcessStatus};
use crate::model::*;
use crate::runner;
use crate::settings::{self, Settings};
use crate::state::AppState;
use crate::{resolve, template, util};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

type St<'a> = State<'a, Arc<AppState>>;

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn get_settings(state: St<'_>) -> Result<Settings> {
    Ok(state.settings_snapshot().await)
}

#[tauri::command]
pub async fn update_settings(state: St<'_>, next: Settings) -> Result<Settings> {
    settings::save(&state.app_data_dir, &next)?;
    {
        let mut guard = state.settings.write().await;
        *guard = next.clone();
    }
    state.supervisor.reset();
    state.emit_process(launcher::status(&state).await);
    // 接続系の設定が変わった可能性があるので張り直す
    state.disconnect().await;
    if let Err(e) = state.reconnect().await {
        state.emit_connection(false, Some(e.to_string())).await;
    }
    Ok(next)
}

/// 失敗時の動作だけを切り替える。実行中にも使うので、接続には触れない (SPEC §6.4)。
#[tauri::command]
pub async fn set_stop_on_failure(state: St<'_>, value: bool) -> Result<Settings> {
    let mut guard = state.settings.write().await;
    let mut next = guard.clone();
    next.execution.stop_on_failure = value;
    settings::save(&state.app_data_dir, &next)?;
    *guard = next.clone();
    Ok(next)
}

#[tauri::command]
pub async fn test_connection(state: St<'_>) -> Result<ConnectionStatus> {
    match state.reconnect().await {
        Ok(client) => {
            let remaining = client.queue_remaining().await.ok();
            Ok(ConnectionStatus {
                http_ok: true,
                ws_ok: state.ws_connected().await,
                api_prefix: client.prefix().to_string(),
                queue_remaining: remaining,
                message: None,
            })
        }
        Err(e) => Ok(ConnectionStatus {
            http_ok: false,
            ws_ok: false,
            api_prefix: String::new(),
            queue_remaining: None,
            message: Some(e.to_string()),
        }),
    }
}

#[tauri::command]
pub async fn connection_status(state: St<'_>) -> Result<ConnectionStatus> {
    let http_ok = state.client().await.is_ok();
    Ok(ConnectionStatus {
        http_ok,
        ws_ok: state.ws_connected().await,
        api_prefix: state.current_prefix().await,
        queue_remaining: None,
        message: None,
    })
}

// ---------------------------------------------------------------------------
// ComfyUI の起動と停止 (SPEC §3.6)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn comfy_process_status(state: St<'_>) -> Result<ProcessStatus> {
    Ok(launcher::status(&state).await)
}

/// ComfyUI の最新ログ。表示するものが無ければ空。
#[tauri::command]
pub async fn comfy_recent_log(state: St<'_>) -> Result<Vec<String>> {
    Ok(launcher::recent_log(&state, 10))
}

/// 起動を始める。応答するまで数分かかりうるので、完了は待たずイベントで知らせる。
#[tauri::command]
pub async fn comfy_start(state: St<'_>) -> Result<()> {
    if !launcher::is_configured(&state.settings_snapshot().await) {
        return Err(AppError::Input(
            "起動コマンドが未設定か、ベース URL がこの PC を指していません".into(),
        ));
    }
    state.supervisor.reset();
    let st = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = launcher::ensure_ready(&st, true).await {
            st.log(None, 0, "error", &e.to_string());
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn comfy_stop(state: St<'_>) -> Result<()> {
    if state.runner.is_busy() {
        return Err(AppError::Input(
            "ジョブの実行中です。先にジョブの実行を停止してください".into(),
        ));
    }
    launcher::stop(&state).await
}

#[tauri::command]
pub async fn read_launch_bat(path: String) -> Result<LaunchCommand> {
    launcher::read_bat(std::path::Path::new(&path))
}

// ---------------------------------------------------------------------------
// テンプレート
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_templates(state: St<'_>) -> Result<Vec<TemplateSummary>> {
    let dir = state.templates_dir().await;
    Ok(template::load_all(&dir)
        .into_iter()
        .map(|(p, t)| template::summarize(&p, &t))
        .collect())
}

#[tauri::command]
pub async fn get_template(state: St<'_>, id: String) -> Result<JobTemplate> {
    let dir = state.templates_dir().await;
    template::load_by_id(&dir, &id)
}

#[tauri::command]
pub async fn save_template(state: St<'_>, tpl: JobTemplate) -> Result<TemplateSummary> {
    template::validate_for_save(&tpl)?;
    let dir = state.templates_dir().await;
    let mut tpl = tpl;
    tpl.updated_at = util::now_iso();
    if tpl.id.trim().is_empty() {
        tpl.id = util::new_id();
        tpl.created_at = tpl.updated_at.clone();
    }
    let path = template::save(&dir, &tpl)?;
    Ok(template::summarize(&path, &tpl))
}

/// テンプレートをごみ箱へ移す。戻り値のパスを `restore_template` に渡せば戻せる。
#[tauri::command]
pub async fn delete_template(state: St<'_>, id: String) -> Result<String> {
    let dir = state.templates_dir().await;
    let path = template::move_to_trash(&dir, &id)?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn restore_template(state: St<'_>, trash_path: String) -> Result<TemplateSummary> {
    let dir = state.templates_dir().await;
    let path = template::restore_from_trash(&dir, std::path::Path::new(&trash_path))?;
    let tpl = template::read_file(&path)?;
    Ok(template::summarize(&path, &tpl))
}

/// テンプレートのごみ箱を空にする。取り消せない。
#[tauri::command]
pub async fn empty_template_trash(state: St<'_>) -> Result<usize> {
    let dir = state.templates_dir().await;
    template::empty_trash(&dir)
}

/// テンプレートを複製する。ID を振り直すので、元のテンプレートから作成済みの
/// ジョブには影響しない。
#[tauri::command]
pub async fn duplicate_template(state: St<'_>, id: String) -> Result<TemplateSummary> {
    let dir = state.templates_dir().await;
    let src = template::load_by_id(&dir, &id)?;
    let now = util::now_iso();
    let copy = JobTemplate {
        id: util::new_id(),
        name: format!("{} のコピー", src.name),
        created_at: now.clone(),
        updated_at: now,
        ..src
    };
    let path = template::save(&dir, &copy)?;
    Ok(template::summarize(&path, &copy))
}

/// Export (API) の JSON ファイルを読み、新しいテンプレートの骨組みを返す。
/// 保存はフロントエンドが `save_template` を呼んで行う。
#[tauri::command]
pub async fn import_workflow(path: String, name: Option<String>) -> Result<JobTemplate> {
    let text = std::fs::read_to_string(&path)?;
    let source: Value = serde_json::from_str(&text)
        .map_err(|e| AppError::Input(format!("JSON として読めません: {e}")))?;

    if !template::looks_like_api_format(&source) {
        return Err(AppError::Input(
            "ComfyUI の「Export (API)」形式ではないようです。\
             通常の保存形式（nodes/links を含む）ではなく、API 用にエクスポートした JSON を指定してください。"
                .into(),
        ));
    }

    let name = name.unwrap_or_else(|| util::file_stem(&path));
    template::from_source(&name, source)
}

#[tauri::command]
pub async fn suggest_parameters(state: St<'_>, template_id: String) -> Result<Vec<Value>> {
    let dir = state.templates_dir().await;
    let tpl = template::load_by_id(&dir, &template_id)?;
    Ok(template::suggest_parameters(&tpl.source))
}

/// テンプレート編集画面の入力補助 (SPEC §5.5)。ComfyUI 未接続なら空を返す。
#[tauri::command]
pub async fn fetch_object_info(state: St<'_>) -> Result<Value> {
    match state.client().await {
        Ok(c) => c.object_info().await.or(Ok(Value::Null)),
        Err(_) => Ok(Value::Null),
    }
}

/// 基本ソースが使っているノードの入力仕様を `/object_info` から取得する (SPEC §5.5)。
///
/// `ckpt_name` や `sampler_name` のような選択肢つきの入力を、手入力させずに
/// ドロップダウンにするために使う。ComfyUI に繋がらない場合は空を返し、
/// テンプレート編集自体は続けられるようにする。
#[tauri::command]
pub async fn fetch_input_specs(state: St<'_>, source: Value) -> Result<Vec<template::InputSpec>> {
    let client = match state.client().await {
        Ok(c) => c,
        Err(_) => return Ok(Vec::new()),
    };
    let info = match client.object_info().await {
        Ok(v) => v,
        Err(e) => {
            log::warn!("/object_info の取得に失敗: {e}");
            return Ok(Vec::new());
        }
    };
    Ok(template::collect_input_specs(&source, &info))
}

// ---------------------------------------------------------------------------
// ジョブ
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_jobs(state: St<'_>, filter: Option<JobFilter>) -> Result<Vec<Job>> {
    state.db.list_jobs(&filter.unwrap_or_default())
}

#[tauri::command]
pub async fn get_job(state: St<'_>, id: String) -> Result<Job> {
    state
        .db
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("ジョブ {id}")))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobDetail {
    pub job: Job,
    /// 作成時点で固定したテンプレート (SPEC §4.3)
    pub template: JobTemplate,
    pub logs: Vec<Value>,
    pub outputs: Vec<OutputItem>,
    /// 参照元テンプレートが更新されているか
    pub template_outdated: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputItem {
    pub node_id: String,
    pub filename: String,
    pub subfolder: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    /// `image` / `video` / `audio` / `file`
    pub media: String,
}

#[tauri::command]
pub async fn get_job_detail(state: St<'_>, id: String) -> Result<JobDetail> {
    let job = state
        .db
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("ジョブ {id}")))?;
    let snapshot = state.db.get_template_snapshot(&id)?;
    let logs = state.db.get_logs(&id)?;

    let dir = state.templates_dir().await;
    let template_outdated = template::load_by_id(&dir, &job.template_id)
        .map(|current| current.updated_at != snapshot.updated_at)
        .unwrap_or(false);

    let outputs = collect_outputs(&state, &job).await;

    Ok(JobDetail {
        job,
        template: snapshot,
        logs,
        outputs,
        template_outdated,
    })
}

async fn collect_outputs(state: &Arc<AppState>, job: &Job) -> Vec<OutputItem> {
    let Some(outputs) = job.outputs.as_ref().and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let client = state.client().await.ok();
    let mut items = Vec::new();

    for (node_id, node_out) in outputs {
        let Some(obj) = node_out.as_object() else {
            continue;
        };
        for (key, arr) in obj {
            let Some(list) = arr.as_array() else { continue };
            for entry in list {
                let Some(filename) = entry.get("filename").and_then(|v| v.as_str()) else {
                    continue;
                };
                let subfolder = entry
                    .get("subfolder")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let kind = entry
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("output")
                    .to_string();
                let url = client
                    .as_ref()
                    .map(|c| c.view_url(filename, &subfolder, &kind))
                    .unwrap_or_default();
                items.push(OutputItem {
                    node_id: node_id.clone(),
                    filename: filename.to_string(),
                    subfolder,
                    kind,
                    url,
                    media: media_kind(key, filename),
                });
            }
        }
    }
    items
}

fn media_kind(key: &str, filename: &str) -> String {
    let ext = util::extension_of(filename).unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => {
            // gif は動画として扱った方が見やすいが、img で再生できるので画像扱い
            "image".into()
        }
        "mp4" | "webm" | "mkv" | "mov" | "avi" => "video".into(),
        "wav" | "mp3" | "flac" | "ogg" | "m4a" => "audio".into(),
        _ => {
            if key.contains("image") {
                "image".into()
            } else if key.contains("video") || key.contains("gif") {
                "video".into()
            } else if key.contains("audio") {
                "audio".into()
            } else {
                "file".into()
            }
        }
    }
}

#[tauri::command]
pub async fn create_job(state: St<'_>, input: NewJob) -> Result<Job> {
    let dir = state.templates_dir().await;
    let tpl = template::load_by_id(&dir, &input.template_id)?;
    let settings = state.settings_snapshot().await;

    let now = util::now_iso();
    let name = input
        .name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| format!("{} {}", tpl.name, now));

    let job = Job {
        id: util::new_id(),
        name,
        template_id: tpl.id.clone(),
        template_name: tpl.name.clone(),
        param_values: input.param_values,
        resolved_values: None,
        resolved_prompt: None,
        state: JobState::Pending,
        result: None,
        failure_kind: None,
        prompt_id: None,
        client_id: None,
        attempt: 0,
        max_retry: input
            .max_retry
            .or(tpl.defaults.max_retry)
            .unwrap_or(settings.retry.max_retry),
        priority: input.priority.unwrap_or(0),
        error_message: None,
        outputs: None,
        created_at: now.clone(),
        updated_at: now,
        started_at: None,
        finished_at: None,
        duration_ms: None,
        deleted_at: None,
    };

    // SPEC §4.3: 作成時点のテンプレートをスナップショットとして固定する
    state.db.insert_job(&job, &tpl)?;
    state.emit_job(&job);
    Ok(job)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobEdit {
    pub id: String,
    pub name: Option<String>,
    pub param_values: Option<ParamValues>,
    pub max_retry: Option<i64>,
    pub priority: Option<i64>,
}

#[tauri::command]
pub async fn update_job(state: St<'_>, edit: JobEdit) -> Result<Job> {
    let mut job = state
        .db
        .get_job(&edit.id)?
        .ok_or_else(|| AppError::NotFound(format!("ジョブ {}", edit.id)))?;

    if job.state == JobState::Running {
        return Err(AppError::Input(
            "実行中のジョブは編集できません。停止してから編集してください。".into(),
        ));
    }

    if let Some(n) = edit.name {
        if !n.trim().is_empty() {
            job.name = n;
        }
    }
    if let Some(v) = edit.param_values {
        job.param_values = v;
    }
    if let Some(r) = edit.max_retry {
        job.max_retry = r.max(0);
    }
    if let Some(p) = edit.priority {
        job.priority = p;
    }
    job.updated_at = util::now_iso();

    state.db.update_job(&job)?;
    state.emit_job(&job);
    Ok(job)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepeatRequest {
    pub ids: Vec<String>,
    /// 各ジョブを何個に複製するか
    pub count: usize,
    /// `random` 指定のシードを複製ごとに抽選して固定値で埋めるか
    #[serde(default)]
    pub reroll_seeds: bool,
}

/// ジョブを複製する。`count` を増やせば「ランダムシードで N 回」になる。
///
/// `reroll_seeds` を立てると、`random` 指定のシードを複製ごとに抽選して
/// 固定値で埋める。これにより 1 ジョブ 1 実行のまま各コピーが別々の絵を出し、
/// かつ個々のジョブは冪等（リトライしても同じシード）になる。
#[tauri::command]
pub async fn duplicate_jobs(state: St<'_>, req: RepeatRequest) -> Result<usize> {
    let count = req.count.clamp(1, 500);
    let mut rows: Vec<(Job, JobTemplate)> = Vec::new();

    for id in &req.ids {
        let src = state
            .db
            .get_job(id)?
            .ok_or_else(|| AppError::NotFound(format!("ジョブ {id}")))?;
        let snapshot = state.db.get_template_snapshot(id)?;

        for i in 0..count {
            let now = util::now_iso();
            let mut values = src.param_values.clone();
            if req.reroll_seeds {
                resolve::reroll_random_seeds(&snapshot, &mut values);
            }
            let name = if count == 1 {
                format!("{} のコピー", src.name)
            } else {
                format!("{} #{:02}", strip_copy_suffix(&src.name), i + 1)
            };

            rows.push((
                Job {
                    id: util::new_id(),
                    name,
                    param_values: values,
                    resolved_values: None,
                    resolved_prompt: None,
                    state: JobState::Pending,
                    result: None,
                    failure_kind: None,
                    prompt_id: None,
                    client_id: None,
                    attempt: 0,
                    error_message: None,
                    outputs: None,
                    created_at: now.clone(),
                    updated_at: now,
                    started_at: None,
                    finished_at: None,
                    duration_ms: None,
                    // 元がごみ箱にあっても、コピーは通常のジョブとして作る
                    deleted_at: None,
                    ..src.clone()
                },
                snapshot.clone(),
            ));
        }
    }

    let n = rows.len();
    state.db.insert_jobs(&rows)?;
    state.emit_jobs_invalidated();
    Ok(n)
}

/// 連番を振り直すとき、既に付いている `#03` のような接尾辞を落とす。
/// 複製を繰り返しても `foo #01 #01` のように伸びないようにするため。
fn strip_copy_suffix(name: &str) -> &str {
    match name.rsplit_once(" #") {
        Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) => head,
        _ => name,
    }
}

/// ジョブをごみ箱へ入れる（論理削除）。`restore_jobs` で取り消せる。
#[tauri::command]
pub async fn delete_jobs(state: St<'_>, ids: Vec<String>) -> Result<usize> {
    // 実行中のものは消さない
    let jobs = state.db.get_jobs_by_ids(&ids)?;
    let running: Vec<String> = jobs
        .iter()
        .filter(|j| j.state == JobState::Running)
        .map(|j| j.id.clone())
        .collect();
    if !running.is_empty() {
        return Err(AppError::Input(format!(
            "実行中のジョブは削除できません（{} 件）。停止してから削除してください。",
            running.len()
        )));
    }
    state.runner.remove_from_queue(&ids);
    let n = state.db.trash_jobs(&ids)?;
    state.emit_jobs_invalidated();
    state.emit_queue();
    Ok(n)
}

/// ごみ箱からジョブを戻す。
#[tauri::command]
pub async fn restore_jobs(state: St<'_>, ids: Vec<String>) -> Result<usize> {
    let n = state.db.restore_jobs(&ids)?;
    state.emit_jobs_invalidated();
    Ok(n)
}

/// ジョブを完全に削除する。取り消せない。
#[tauri::command]
pub async fn purge_jobs(state: St<'_>, ids: Vec<String>) -> Result<usize> {
    let n = state.db.purge_jobs(&ids)?;
    state.emit_jobs_invalidated();
    Ok(n)
}

/// ごみ箱を空にする。取り消せない。
#[tauri::command]
pub async fn empty_job_trash(state: St<'_>) -> Result<usize> {
    let ids = state.db.trashed_ids()?;
    let n = state.db.purge_jobs(&ids)?;
    state.emit_jobs_invalidated();
    Ok(n)
}

#[tauri::command]
pub async fn trashed_job_count(state: St<'_>) -> Result<usize> {
    Ok(state.db.trashed_ids()?.len())
}

/// ジョブを「未実行」に戻す。再実行および `要確認` の解消に使う (SPEC §7.2)。
#[tauri::command]
pub async fn reset_jobs(state: St<'_>, ids: Vec<String>) -> Result<usize> {
    let jobs = state.db.get_jobs_by_ids(&ids)?;
    let mut n = 0;
    for mut job in jobs {
        if job.state == JobState::Running {
            continue;
        }
        job.state = JobState::Pending;
        job.result = None;
        job.failure_kind = None;
        job.error_message = None;
        job.prompt_id = None;
        job.attempt = 0;
        job.started_at = None;
        job.finished_at = None;
        job.duration_ms = None;
        // 指定は残したまま確定値だけ捨てる。`random` シードは次の実行で再抽選される。
        job.resolved_values = None;
        job.updated_at = util::now_iso();
        state.db.update_job(&job)?;
        state.emit_job(&job);
        n += 1;
    }
    state.emit_jobs_invalidated();
    Ok(n)
}

/// `要確認` のジョブを成功として確定する (SPEC §7.2)。
#[tauri::command]
pub async fn confirm_jobs(state: St<'_>, ids: Vec<String>, success: bool) -> Result<usize> {
    let jobs = state.db.get_jobs_by_ids(&ids)?;
    let mut n = 0;
    for mut job in jobs {
        if job.state != JobState::Unknown {
            continue;
        }
        job.state = JobState::Completed;
        job.result = Some(if success {
            JobResult::Success
        } else {
            JobResult::Failure
        });
        job.failure_kind = if success {
            None
        } else {
            Some(FailureKind::Unknown)
        };
        job.error_message = Some("利用者が状態を確定しました".into());
        job.finished_at = Some(util::now_iso());
        job.updated_at = util::now_iso();
        state.db.update_job(&job)?;
        state.emit_job(&job);
        n += 1;
    }
    state.emit_jobs_invalidated();
    Ok(n)
}

/// 最新のテンプレート定義でジョブを作り直す (SPEC §4.3)。
#[tauri::command]
pub async fn rebase_job(state: St<'_>, id: String) -> Result<Job> {
    let src = state
        .db
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("ジョブ {id}")))?;
    let dir = state.templates_dir().await;
    let current = template::load_by_id(&dir, &src.template_id)?;

    let now = util::now_iso();
    let job = Job {
        id: util::new_id(),
        name: format!("{}（最新定義）", src.name),
        template_name: current.name.clone(),
        param_values: src.param_values.clone(),
        resolved_values: None,
        resolved_prompt: None,
        state: JobState::Pending,
        result: None,
        failure_kind: None,
        prompt_id: None,
        client_id: None,
        attempt: 0,
        error_message: None,
        outputs: None,
        created_at: now.clone(),
        updated_at: now,
        started_at: None,
        finished_at: None,
        duration_ms: None,
        deleted_at: None,
        ..src
    };
    state.db.insert_job(&job, &current)?;
    state.emit_jobs_invalidated();
    Ok(job)
}

#[tauri::command]
pub async fn job_counts(state: St<'_>) -> Result<Value> {
    let rows = state.db.count_by_state()?;
    let mut out = serde_json::Map::new();
    for (state_str, result, count) in rows {
        let key = match (state_str.as_str(), result.as_deref()) {
            ("completed", Some(r)) => format!("completed.{r}"),
            (s, _) => s.to_string(),
        };
        let entry = out.entry(key).or_insert(Value::from(0));
        *entry = Value::from(entry.as_i64().unwrap_or(0) + count);
    }
    Ok(Value::Object(out))
}

/// 実行前検証だけを行う。UI で実行ボタンの可否を出すために使う (SPEC §5.4)。
#[tauri::command]
pub async fn validate_job(state: St<'_>, id: String) -> Result<Vec<String>> {
    let job = state
        .db
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("ジョブ {id}")))?;
    let tpl = state.db.get_template_snapshot(&id)?;
    match resolve::validate(&tpl, &job.param_values) {
        Ok(()) => Ok(Vec::new()),
        Err(AppError::Input(msg)) => Ok(msg.lines().map(|s| s.to_string()).collect()),
        Err(e) => Err(e),
    }
}

/// 解決済みプロンプトのプレビュー（デバッグ用、SPEC §8.3）。
#[tauri::command]
pub async fn preview_prompt(state: St<'_>, id: String) -> Result<Value> {
    let job = state
        .db
        .get_job(&id)?
        .ok_or_else(|| AppError::NotFound(format!("ジョブ {id}")))?;
    let tpl = state.db.get_template_snapshot(&id)?;
    let settings = state.settings_snapshot().await;
    // アップロードは行わないので、comfyInputFile はローカルのファイル名で代用する。
    let uploads = resolve::pending_uploads(&tpl, &job.param_values)
        .into_iter()
        .map(|(pid, path)| (pid, util::file_name(&path)))
        .collect();
    let (prompt, _) = resolve::resolve(&tpl, &job.param_values, &settings, &uploads)?;
    Ok(prompt)
}

// ---------------------------------------------------------------------------
// 実行 (SPEC §6.2 / §6.6)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn run_jobs(state: St<'_>, ids: Vec<String>) -> Result<usize> {
    // 実行完了・要確認のものは未実行に戻してから積む
    let jobs = state.db.get_jobs_by_ids(&ids)?;
    let mut runnable: Vec<String> = Vec::new();
    for mut job in jobs {
        if job.state == JobState::Running {
            continue;
        }
        // ごみ箱のジョブは実行しない。戻してから実行させる。
        if job.deleted_at.is_some() {
            continue;
        }
        if job.state != JobState::Pending {
            job.state = JobState::Pending;
            job.result = None;
            job.failure_kind = None;
            job.error_message = None;
            job.prompt_id = None;
            job.attempt = 0;
            job.started_at = None;
            job.finished_at = None;
            job.duration_ms = None;
            job.resolved_values = None;
            job.updated_at = util::now_iso();
            state.db.update_job(&job)?;
            state.emit_job(&job);
        }
        runnable.push(job.id);
    }
    // 呼び出し側が指定した順序を保つ
    runnable.sort_by_key(|id| ids.iter().position(|x| x == id).unwrap_or(usize::MAX));

    let n = state.runner.enqueue(runnable);
    state.emit_queue();
    Ok(n)
}

#[tauri::command]
pub async fn run_pending(state: St<'_>) -> Result<usize> {
    let ids = state.db.job_ids_in_state(JobState::Pending)?;
    let n = state.runner.enqueue(ids);
    state.emit_queue();
    Ok(n)
}

#[tauri::command]
pub async fn stop_run(state: St<'_>, immediate: bool) -> Result<()> {
    if immediate {
        state.runner.stop_immediate();
        // 実行中のものは ComfyUI 側も止める
        if let Ok(client) = state.client().await {
            let _ = client.interrupt().await;
        }
    } else {
        state.runner.stop_graceful();
    }
    state.emit_queue();
    Ok(())
}

/// 実行中の 1 ジョブだけを中断する。連続実行は継続する (SPEC §6.6)。
#[tauri::command]
pub async fn interrupt_current(state: St<'_>) -> Result<()> {
    let client = state.client().await?;
    state.runner.request_interrupt();
    client.interrupt().await
}

#[tauri::command]
pub async fn queue_status(state: St<'_>) -> Result<QueueStatus> {
    Ok(state.runner.status())
}

// ---------------------------------------------------------------------------
// バッチ生成 (SPEC §9)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn batch_preview(state: St<'_>, req: BatchRequest) -> Result<BatchPreview> {
    let dir = state.templates_dir().await;
    let tpl = template::load_by_id(&dir, &req.template_id)?;
    let limit = state.settings_snapshot().await.batch.max_generate;
    batch::preview(&req, &tpl, limit)
}

#[tauri::command]
pub async fn batch_create(state: St<'_>, req: BatchRequest) -> Result<usize> {
    let dir = state.templates_dir().await;
    let tpl = template::load_by_id(&dir, &req.template_id)?;
    let settings = state.settings_snapshot().await;

    let jobs = batch::build_jobs(&req, &tpl, settings.retry.max_retry)?;
    let rows: Vec<(Job, JobTemplate)> = jobs.into_iter().map(|j| (j, tpl.clone())).collect();
    let n = rows.len();
    state.db.insert_jobs(&rows)?;
    state.emit_jobs_invalidated();
    Ok(n)
}

#[tauri::command]
pub async fn scan_folder(
    dir: String,
    pattern: Option<String>,
    recursive: Option<bool>,
) -> Result<Vec<String>> {
    batch::scan_folder(&dir, pattern.as_deref(), recursive.unwrap_or(false))
}

// ---------------------------------------------------------------------------
// 書き出しと取り込み (SPEC §11)
// ---------------------------------------------------------------------------

/// 取り込む前に中身だけを見て種別を答える。
///
/// フロントエンドは基本ソースのときだけテンプレート編集画面を開くため、
/// 実際に取り込む前に種別を知る必要がある。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportInfo {
    /// `source` / `template` / `templates` / `jobs`
    pub kind: String,
    /// 表示用のファイル名
    pub name: String,
    pub template_count: usize,
    pub job_count: usize,
}

#[tauri::command]
pub async fn inspect_import(path: String) -> Result<ImportInfo> {
    let incoming = exchange::read_file(std::path::Path::new(&path))?;
    Ok(ImportInfo {
        kind: incoming.kind().to_string(),
        name: util::file_name(&path),
        template_count: incoming.template_count(),
        job_count: incoming.job_count(),
    })
}

/// テンプレートを書き出す。
///
/// 1 件なら `*.jobtemplate.json` と同じ形にする。テンプレートフォルダに
/// 置かれているファイルと区別する理由がなく、そのまま取り込み直せるため。
#[tauri::command]
pub async fn export_templates(state: St<'_>, ids: Vec<String>, path: String) -> Result<usize> {
    if ids.is_empty() {
        return Err(AppError::Input("書き出すテンプレートがありません".into()));
    }
    let dir = state.templates_dir().await;
    let mut templates = Vec::with_capacity(ids.len());
    for id in &ids {
        templates.push(template::load_by_id(&dir, id)?);
    }

    let out = std::path::Path::new(&path);
    if let [only] = templates.as_slice() {
        exchange::write_json(out, &exchange::for_export(only))?;
    } else {
        exchange::write_json(out, &exchange::templates_bundle(templates.clone()))?;
    }
    Ok(templates.len())
}

/// ジョブを書き出す。作成時点のテンプレート (SPEC §4.3) も同じファイルに入れる。
#[tauri::command]
pub async fn export_jobs(state: St<'_>, ids: Vec<String>, path: String) -> Result<usize> {
    if ids.is_empty() {
        return Err(AppError::Input("書き出すジョブがありません".into()));
    }
    let mut jobs = Vec::with_capacity(ids.len());
    let mut templates: Vec<JobTemplate> = Vec::new();

    // 呼び出し側が並べた順で書き出す
    for id in &ids {
        let job = state
            .db
            .get_job(id)?
            .ok_or_else(|| AppError::NotFound(format!("ジョブ {id}")))?;
        let snapshot = state.db.get_template_snapshot(id)?;
        jobs.push(exchange::to_exported_job(&job, &snapshot));
        // テンプレートを編集していると、同じ ID でも版の違うものが混ざる
        if !templates
            .iter()
            .any(|t| t.id == snapshot.id && t.updated_at == snapshot.updated_at)
        {
            templates.push(snapshot);
        }
    }

    let n = jobs.len();
    exchange::write_json(
        std::path::Path::new(&path),
        &exchange::jobs_bundle(jobs, templates),
    )?;
    Ok(n)
}

/// JSON を取り込む。種別は中身から判定する。
///
/// 基本ソースはパラメータ未設定のテンプレートとして入る。1 件だけ選んだ場合に
/// 編集画面を開くかどうかはフロントエンドの判断に任せる。
#[tauri::command]
pub async fn import_file(state: St<'_>, path: String) -> Result<ImportOutcome> {
    let incoming = exchange::read_file(std::path::Path::new(&path))?;
    let dir = state.templates_dir().await;
    let kind = incoming.kind().to_string();

    let mut outcome = ImportOutcome {
        kind: kind.clone(),
        ..Default::default()
    };

    let (templates, bundle_jobs) = match incoming {
        Incoming::Source(source) => (
            vec![template::from_source(&util::file_stem(&path), source)?],
            None,
        ),
        Incoming::Template(tpl) => (vec![*tpl], None),
        Incoming::Bundle(b) => {
            let b = *b;
            if b.kind == exchange::KIND_JOBS {
                (Vec::new(), Some(b))
            } else {
                (b.templates, None)
            }
        }
    };

    if !templates.is_empty() {
        let (added, skipped) = exchange::install_templates(&dir, &templates)?;
        outcome.templates_added = added.len();
        outcome.templates_skipped = skipped;
        outcome.template_ids = added;
    }

    if let Some(bundle) = bundle_jobs {
        let settings = state.settings_snapshot().await;
        let rows = exchange::jobs_from_bundle(&bundle, settings.retry.max_retry)?;

        // ジョブだけ入れてもテンプレートを辿れないと詰むので、足りない分を補う
        let missing = exchange::missing_templates(&dir, &rows);
        if !missing.is_empty() {
            let (added, skipped) = exchange::install_templates(&dir, &missing)?;
            outcome.templates_added += added.len();
            outcome.templates_skipped += skipped;
            outcome.template_ids.extend(added);
        }

        outcome.jobs_added = rows.len();
        state.db.insert_jobs(&rows)?;
        state.emit_jobs_invalidated();
    }

    Ok(outcome)
}

// ---------------------------------------------------------------------------
// ファイル・出力
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn open_path(state: St<'_>, path: String) -> Result<()> {
    state
        .app
        .opener()
        .open_path(path, None::<&str>)
        .map_err(|e| AppError::Other(e.to_string()))
}

/// プレビューとして読み込む出力ファイルの上限。
/// これを超えるものはサムネイル化せず、ファイル名表示にフォールバックする。
const MAX_PREVIEW_BYTES: usize = 24 * 1024 * 1024;

/// 出力ファイルを取得して data URI として返す (SPEC §8.3)。
///
/// WebView から ComfyUI の `/view` を直接読むとブロックされるため、
/// コア側で取得して渡す。取得先は接続中の ComfyUI に限定する。
#[tauri::command]
pub async fn fetch_preview(state: St<'_>, url: String) -> Result<Option<String>> {
    use base64::Engine as _;

    let client = state.client().await?;
    if !url.starts_with(client.base_url()) {
        return Err(AppError::Input(
            "接続中の ComfyUI 以外の URL は取得できません".into(),
        ));
    }

    match client.fetch_bytes(&url, MAX_PREVIEW_BYTES).await? {
        Some((mime, bytes)) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            Ok(Some(format!("data:{mime};base64,{b64}")))
        }
        None => Ok(None),
    }
}

/// 出力プレビューの `/view` URL を既定のブラウザで開く。
/// 出力ファイルは ComfyUI 側のファイルシステム上にあるため、ローカルパスとしては開けない。
#[tauri::command]
pub async fn open_url(state: St<'_>, url: String) -> Result<()> {
    state
        .app
        .opener()
        .open_url(url, None::<&str>)
        .map_err(|e| AppError::Other(e.to_string()))
}

#[tauri::command]
pub async fn reveal_path(state: St<'_>, path: String) -> Result<()> {
    state
        .app
        .opener()
        .reveal_item_in_dir(path)
        .map_err(|e| AppError::Other(e.to_string()))
}

#[tauri::command]
pub async fn path_exists(path: String, directory: Option<bool>) -> Result<bool> {
    let p = std::path::Path::new(&path);
    Ok(if directory.unwrap_or(false) {
        p.is_dir()
    } else {
        p.exists()
    })
}

#[tauri::command]
pub async fn app_paths(state: St<'_>) -> Result<Value> {
    let templates = state.templates_dir().await;
    Ok(serde_json::json!({
        "appDataDir": state.app_data_dir.to_string_lossy(),
        "templatesDir": templates.to_string_lossy(),
        "databasePath": state.app_data_dir.join("jobs.sqlite3").to_string_lossy(),
        "settingsPath": settings::settings_path(&state.app_data_dir).to_string_lossy(),
    }))
}

/// 起動時復元をもう一度走らせる（接続復旧後の手動再判定用）。
#[tauri::command]
pub async fn recheck_running(state: St<'_>) -> Result<()> {
    let st = state.inner().clone();
    runner::recover_on_startup(&st).await;
    Ok(())
}
