pub mod batch;
pub mod comfy;
pub mod commands;
pub mod db;
pub mod error;
pub mod exchange;
pub mod launcher;
pub mod model;
pub mod resolve;
pub mod runner;
pub mod settings;
pub mod state;
pub mod template;
pub mod util;

use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

/// 開発中に使っていた `%APPDATA%/ComfyClient` から識別子のパスへデータを移す。
///
/// 配置を識別子に揃えたときの一度きりの移行。0.1.0 を配布したあとは削除してよい。
/// 移行先が既にある場合は触らない（アンインストール時にデータを残して
/// 再インストールした場合、そちらが正であるため）。
fn migrate_legacy_data_dir(handle: &AppHandle, target: &Path) {
    if target.exists() {
        return;
    }
    let Ok(base) = handle.path().data_dir() else {
        return;
    };
    let legacy = base.join("ComfyClient");
    if !legacy.is_dir() {
        return;
    }
    match std::fs::rename(&legacy, target) {
        Ok(()) => log::info!(
            "データを {} から {} へ移行しました",
            legacy.display(),
            target.display()
        ),
        // 移行に失敗しても起動は続ける。旧データは手で移せるよう残しておく。
        Err(e) => log::warn!(
            "データの移行に失敗しました（{} はそのまま残っています）: {e}",
            legacy.display()
        ),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let mut builder = tauri::Builder::default();

    // SPEC §6.7: ジョブの二重実行を防ぐため単一インスタンスに限定する。
    #[cfg(windows)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }));
    }

    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let handle = app.handle().clone();

            // 識別子のパス（%APPDATA%/dev.comfyclient.desktop/）に置く。
            // インストーラのアンインストール処理が削除するのはこのパスなので、
            // 別の場所に置くと「アプリケーションデータを削除」が効かず、
            // 表示と挙動が食い違ってしまう (SPEC §1.3)。
            let app_data_dir = handle
                .path()
                .app_data_dir()
                .expect("アプリケーションデータディレクトリを解決できません");
            migrate_legacy_data_dir(&handle, &app_data_dir);
            std::fs::create_dir_all(&app_data_dir)?;

            let settings = settings::load(&app_data_dir);
            std::fs::create_dir_all(settings.templates_dir(&app_data_dir))?;

            let db = db::Db::open(&app_data_dir.join("jobs.sqlite3"))?;
            let (runner, wake_rx) = runner::Runner::new();

            let state = Arc::new(state::AppState::new(
                handle.clone(),
                db,
                app_data_dir,
                settings,
                runner,
            ));
            launcher::adopt(&state);
            app.manage(state.clone());

            // ジョブ実行ワーカー
            tauri::async_runtime::spawn({
                let state = state.clone();
                async move { runner::worker(state, wake_rx).await }
            });

            // 起動時の状態復元 (SPEC §7)。接続待ちで UI を止めないよう非同期に行う。
            tauri::async_runtime::spawn({
                let state = state.clone();
                async move {
                    match state.reconnect().await {
                        Ok(_) => state.emit_connection(true, None).await,
                        Err(e) => state.emit_connection(false, Some(e.to_string())).await,
                    }
                    runner::recover_on_startup(&state).await;
                    // 復元の判定が済んでから。先に起動すると履歴が空の ComfyUI に問い合わせてしまう
                    launcher::monitor(state).await;
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::update_settings,
            commands::set_stop_on_failure,
            commands::test_connection,
            commands::connection_status,
            commands::list_templates,
            commands::get_template,
            commands::save_template,
            commands::delete_template,
            commands::restore_template,
            commands::empty_template_trash,
            commands::duplicate_template,
            commands::import_workflow,
            commands::suggest_parameters,
            commands::fetch_object_info,
            commands::fetch_input_specs,
            commands::list_jobs,
            commands::get_job,
            commands::get_job_detail,
            commands::create_job,
            commands::update_job,
            commands::duplicate_jobs,
            commands::delete_jobs,
            commands::restore_jobs,
            commands::purge_jobs,
            commands::empty_job_trash,
            commands::trashed_job_count,
            commands::reset_jobs,
            commands::confirm_jobs,
            commands::rebase_job,
            commands::job_counts,
            commands::validate_job,
            commands::preview_prompt,
            commands::run_jobs,
            commands::run_pending,
            commands::stop_run,
            commands::interrupt_current,
            commands::queue_status,
            commands::batch_preview,
            commands::batch_create,
            commands::scan_folder,
            commands::inspect_import,
            commands::export_templates,
            commands::export_jobs,
            commands::import_file,
            commands::fetch_preview,
            commands::open_path,
            commands::open_url,
            commands::reveal_path,
            commands::path_exists,
            commands::app_paths,
            commands::recheck_running,
            commands::comfy_process_status,
            commands::comfy_recent_log,
            commands::comfy_start,
            commands::comfy_stop,
            commands::read_launch_bat,
        ])
        .build(tauri::generate_context!())
        .expect("ComfyClient の起動に失敗しました")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<Arc<state::AppState>>() {
                    tauri::async_runtime::block_on(launcher::stop_on_exit(&state));
                }
            }
        });
}
