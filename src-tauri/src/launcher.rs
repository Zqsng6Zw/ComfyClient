//! ローカルの ComfyUI の起動と監視 (SPEC §3.6)。
//!
//! 起動した ComfyUI はこのアプリより長生きしてよい。アプリを閉じても実行中の
//! ジョブを続けさせ、次回起動時に追跡を再開するため、終了時に道連れにしない。
//! 出力をパイプではなくファイルに流すのも同じ理由による。

use crate::error::{AppError, Result};
use crate::settings::{ApiPrefixMode, LaunchMode, LaunchSettings, Settings};
use crate::state::AppState;
use serde::Serialize;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

pub const EV_PROCESS: &str = "comfy-process-changed";

/// 再起動回数を数える時間幅。
const RESTART_WINDOW: Duration = Duration::from_secs(600);
/// 一度も応答しないまま終了するのを何回まで許すか。設定の誤りなら何度やっても同じ。
const MAX_STARTUP_FAILURES: u32 = 3;
const MONITOR_INTERVAL: Duration = Duration::from_secs(3);
/// 残しておく過去のログの数。落ちたときのログが再起動で消えないようにする。
const KEEP_LOGS: u32 = 20;
/// ジョブごとの再起動で、止めた ComfyUI のポートが閉じるのを待つ上限。
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);
/// アプリを閉じるとき、ComfyUI のキューの確認にかける上限。
const EXIT_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
/// 末尾を読む量。進捗バーは 1 行が長くなるので余裕をもたせる。
const LOG_TAIL_BYTES: u64 = 32 * 1024;

// ---------------------------------------------------------------------------
// .bat の読み取り
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchCommand {
    pub program: String,
    pub args: String,
    pub working_dir: String,
    /// 読み取れたが再現できない行など、利用者に確かめてほしいこと
    pub warnings: Vec<String>,
}

/// 起動用の .bat から ComfyUI の起動コマンドを取り出す。
///
/// .bat をそのまま実行しないのは、末尾の `pause` で cmd が残り、
/// python が落ちたことをプロセスの終了として検知できないため。
pub fn read_bat(path: &Path) -> Result<LaunchCommand> {
    let bytes = std::fs::read(path)?;
    let dir = path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    parse_bat(&decode(&bytes), &dir)
}

fn parse_bat(text: &str, dir: &str) -> Result<LaunchCommand> {
    // 行末の ^ は継続行
    let joined = text.replace("\r\n", "\n").replace("^\n", " ");
    let mut found: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    for line in joined.lines() {
        let line = line.trim().trim_start_matches('@').trim();
        let lower = line.to_lowercase();
        let word = lower.split_whitespace().next().unwrap_or("");
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        match word {
            "rem" | "echo" | "echo." | "pause" | "title" | "exit" | "setlocal" | "endlocal"
            | "chcp" | "cls" | "color" => continue,
            _ => {}
        }
        if lower.contains("main.py") {
            found.push(line.to_string());
        } else {
            warnings.push(format!("次の行は引き継がれません: {line}"));
        }
    }

    let line = match found.as_slice() {
        [one] => one.clone(),
        [] => {
            return Err(AppError::Input(
                "ComfyUI を起動する行（main.py を含む行）が見つかりません".into(),
            ))
        }
        _ => {
            return Err(AppError::Input(
                "ComfyUI を起動する行が複数あります。使う行の内容を手で入力してください".into(),
            ))
        }
    };

    // %~dp0 は末尾に \ が付いた .bat のフォルダ
    let line = line.replace("%~dp0", &format!("{}\\", dir.trim_end_matches('\\')));
    if line.contains(['%', '&', '|', '<', '>']) {
        return Err(AppError::Input(format!(
            "変数・リダイレクト・連結を含む行は読み取れません。手で入力してください: {line}"
        )));
    }

    let (program, args) = if let Some(rest) = line.strip_prefix('"') {
        rest.split_once('"').unwrap_or((rest, ""))
    } else {
        line.split_once(char::is_whitespace).unwrap_or((&line, ""))
    };
    if matches!(program.to_lowercase().as_str(), "start" | "call" | "cmd") {
        return Err(AppError::Input(format!(
            "{program} を使う行は読み取れません。手で入力してください: {line}"
        )));
    }
    Ok(LaunchCommand {
        program: program.to_string(),
        args: args.trim().to_string(),
        working_dir: dir.to_string(),
        warnings,
    })
}

/// 日本語 Windows の .bat は CP932 のことが多いので、UTF-8 でなければ ANSI として読む。
fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => sys::decode_ansi(bytes),
    }
}

/// `program` にパスが含まれるなら作業フォルダを基準に解決する。
/// 子プロセスの作業フォルダは相対パスの解決に使われないため。
fn resolve_program(program: &str, working_dir: &Path) -> PathBuf {
    let p = Path::new(program);
    if p.is_relative() && program.contains(['\\', '/']) {
        // `.\` が残っていると見づらいだけなので落とす
        working_dir.join(p.strip_prefix(".").unwrap_or(p))
    } else {
        p.to_path_buf()
    }
}

// ---------------------------------------------------------------------------
// 接続先の確認
// ---------------------------------------------------------------------------

/// 接続先がこの PC なら `(ホスト, ポート)` を返す。他の PC の ComfyUI は起動できない。
fn local_endpoint(settings: &Settings) -> Option<(String, u16)> {
    let url = reqwest::Url::parse(&settings.normalized_base_url()).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']).to_string();
    let local = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    local.then_some((host, url.port_or_known_default()?))
}

pub fn is_configured(settings: &Settings) -> bool {
    !settings.launch.program.trim().is_empty() && local_endpoint(settings).is_some()
}

pub fn is_enabled(settings: &Settings) -> bool {
    settings.launch.mode != LaunchMode::Off && is_configured(settings)
}

pub fn restarts_each_job(settings: &Settings) -> bool {
    settings.launch.restart_each_job && is_enabled(settings)
}

async fn ping(settings: &Settings) -> bool {
    let prefix = match settings.comfyui.api_prefix {
        ApiPrefixMode::Api => "/api",
        _ => "",
    };
    let url = format!("{}{prefix}/system_stats", settings.normalized_base_url());
    let Ok(http) = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return false;
    };
    matches!(http.get(url).send().await, Ok(r) if r.status().is_success())
}

/// 応答はなくてもポートが開いていれば、ComfyUI は重い処理の最中かもしれない。
async fn port_open(settings: &Settings) -> bool {
    let Some((host, port)) = local_endpoint(settings) else {
        return false;
    };
    let connect = tokio::net::TcpStream::connect((host.as_str(), port));
    matches!(
        tokio::time::timeout(Duration::from_secs(3), connect).await,
        Ok(Ok(_))
    )
}

// ---------------------------------------------------------------------------
// プロセス
// ---------------------------------------------------------------------------

struct Managed {
    process: Process,
    ready: bool,
}

enum Process {
    Child {
        child: std::process::Child,
        tree: sys::Tree,
        program: PathBuf,
    },
    /// 前回このアプリが起動し、アプリを閉じたあとも動いていたもの
    Adopted(sys::Adopted),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Liveness {
    /// このアプリが起動したものではない
    Unmanaged,
    Alive,
    Dead(i32),
}

impl Managed {
    fn liveness(&mut self) -> Liveness {
        match &mut self.process {
            Process::Child {
                child,
                tree,
                program,
            } => match child.try_wait() {
                Ok(Some(status)) => {
                    let code = status.code().unwrap_or(-1);
                    // ComfyUI-Manager の再起動は os.execv で行われ、Windows では
                    // 「新しいプロセスを作って元は 0 で終わる」動きになる。
                    if code == 0 && tree.contains_image(program) {
                        Liveness::Alive
                    } else {
                        Liveness::Dead(code)
                    }
                }
                _ => Liveness::Alive,
            },
            Process::Adopted(p) => match p.exit_code() {
                None => Liveness::Alive,
                // 上と同じ再起動かもしれないが、子孫は追えないので判断しない
                Some(0) => Liveness::Unmanaged,
                Some(code) => Liveness::Dead(code),
            },
        }
    }

    fn kill(&mut self) {
        match &mut self.process {
            Process::Child { child, tree, .. } => {
                tree.kill();
                let _ = child.kill();
                let _ = child.wait();
            }
            Process::Adopted(p) => p.kill(),
        }
    }
}

fn spawn(launch: &LaunchSettings, log_path: &Path) -> Result<Managed> {
    let program_text = launch.program.trim();
    let dir = match launch.working_dir.trim() {
        "" => Path::new(program_text)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default(),
        d => PathBuf::from(d),
    };
    let program = resolve_program(program_text, &dir);

    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    rotate_logs(log_path);
    let _ = std::fs::remove_file(pid_path(log_path));
    let log = std::fs::File::create(log_path)?;

    let mut cmd = std::process::Command::new(&program);
    if !dir.as_os_str().is_empty() {
        cmd.current_dir(&dir);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        // ファイルに流すと Python は CP932 で書こうとし、絵文字を出力する
        // カスタムノードが UnicodeEncodeError で読み込めなくなる。
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUNBUFFERED", "1");
    sys::configure(&mut cmd, &launch.args);

    let child = cmd
        .spawn()
        .map_err(|e| AppError::Other(format!("{} を起動できません: {e}", program.display())))?;
    let tree = sys::Tree::new(&child);
    if let Err(e) = record_pid(log_path, child.id()) {
        log::warn!("ComfyUI の PID を記録できません: {e}");
    }
    Ok(Managed {
        process: Process::Child {
            child,
            tree,
            program,
        },
        ready: false,
    })
}

impl Managed {
    fn pid(&self) -> u32 {
        match &self.process {
            Process::Child { child, .. } => child.id(),
            Process::Adopted(p) => p.pid(),
        }
    }
}

fn pid_path(log_path: &Path) -> PathBuf {
    log_path.with_extension("pid")
}

/// アプリを開き直したあとも、自分が起動した ComfyUI だと分かるように記録する。
/// PID は使い回されるので、作成時刻と組にする。
fn record_pid(log_path: &Path, pid: u32) -> std::io::Result<()> {
    let Some(p) = sys::Adopted::open(pid) else {
        return Ok(());
    };
    std::fs::write(pid_path(log_path), format!("{pid} {}", p.created()))
}

/// 以前このアプリが起動し、今も動いている ComfyUI。
fn recorded_process(log_path: &Path) -> Option<sys::Adopted> {
    let text = std::fs::read_to_string(pid_path(log_path)).ok()?;
    let (pid, created) = text.split_once(' ')?;
    let p = sys::Adopted::open(pid.parse().ok()?)?;
    (p.exit_code().is_none() && p.created() == created.trim().parse::<u64>().ok()?).then_some(p)
}

/// 前回起動した ComfyUI が残っていれば引き継ぐ。アプリの起動時に一度だけ呼ぶ。
pub fn adopt(state: &AppState) {
    if let Some(p) = recorded_process(&log_path(state)) {
        log::info!("前回起動した ComfyUI を引き継ぎます (pid={})", p.pid());
        let mut g = state.supervisor.lock();
        g.managed = Some(Managed {
            process: Process::Adopted(p),
            ready: true,
        });
        g.state = ProcessState::Running;
    }
}

fn rotate_logs(path: &Path) {
    let old = |n: u32| path.with_extension(format!("{n}.log"));
    for n in (1..KEEP_LOGS).rev() {
        let _ = std::fs::rename(old(n), old(n + 1));
    }
    let _ = std::fs::rename(path, old(1));
}

/// ログの末尾。空行は除く。
fn log_tail(path: &Path, lines: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<(Vec<u8>, bool)> {
        let mut f = std::fs::File::open(path)?;
        let start = f.metadata()?.len().saturating_sub(LOG_TAIL_BYTES);
        f.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        Ok((buf, start > 0))
    };
    let (buf, cut) = read().unwrap_or_default();
    let mut all = visible_lines(&String::from_utf8_lossy(&buf), cut);
    all.split_off(all.len().saturating_sub(lines))
}

/// 端末に見えるはずの行を取り出す。`cut` なら先頭は行の途中から始まっている。
///
/// 進捗バーは `\r` で同じ行を書き換えるので、最後に書かれた分だけを残す。
fn visible_lines(text: &str, cut: bool) -> Vec<String> {
    strip_ansi(text)
        .split('\n')
        .enumerate()
        .filter_map(|(i, line)| {
            let line = line.trim_end();
            if cut && i == 0 && !line.contains('\r') {
                return None;
            }
            let last = line.rsplit('\r').find(|s| !s.trim().is_empty())?;
            Some(last.trim_end().to_string())
        })
        .collect()
}

/// 画面に出す最新のログ。このアプリが起動した ComfyUI のものでなければ空。
///
/// アプリを開き直すと起動した記録は失われるが、ComfyUI はログに書き続けている。
/// ファイルが書き込み用に開かれたままなら、その ComfyUI のログとみなす。
pub fn recent_log(state: &AppState, lines: usize) -> Vec<String> {
    let path = log_path(state);
    let ours = state.supervisor.lock().state != ProcessState::Unmanaged;
    if ours || sys::is_being_written(&path) {
        log_tail(&path, lines)
    } else {
        Vec::new()
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // ESC [ ... 英字
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 異常終了のコードは 16 進のほうが調べやすい（例: 0xC0000005 はアクセス違反）。
fn describe_exit(code: i32) -> String {
    if code < 0 {
        format!("0x{:08X}", code as u32)
    } else {
        code.to_string()
    }
}

// ---------------------------------------------------------------------------
// 監視役
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProcessState {
    /// このアプリは起動していない（手動で起動したものに接続中の場合を含む）
    #[default]
    Unmanaged,
    Starting,
    Running,
    /// 起動していたものが終了した
    Exited,
    /// 起動を諦めた
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessStatus {
    pub state: ProcessState,
    /// 起動コマンドが設定されていて、このアプリから起動できるか
    pub configured: bool,
    pub message: Option<String>,
    pub log_path: String,
}

#[derive(Default)]
struct Inner {
    managed: Option<Managed>,
    launches: VecDeque<Instant>,
    state: ProcessState,
    message: Option<String>,
    /// 利用者が止めた。勝手に起動し直さない。
    user_stopped: bool,
}

#[derive(Default)]
pub struct Supervisor {
    inner: StdMutex<Inner>,
    /// 起動処理は同時に 1 つだけ
    starting: tokio::sync::Mutex<()>,
}

impl Supervisor {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn liveness(&self) -> Liveness {
        match self.lock().managed.as_mut() {
            Some(m) => m.liveness(),
            None => Liveness::Unmanaged,
        }
    }

    /// 利用者の操作で始まる区切り。以前の失敗を引きずらない。
    pub fn reset(&self) {
        let mut g = self.lock();
        g.launches.clear();
        g.user_stopped = false;
        if g.state == ProcessState::Failed {
            g.state = ProcessState::Unmanaged;
            g.message = None;
        }
    }

    fn take_launch_slot(&self, max_restarts: u32) -> bool {
        let mut g = self.lock();
        while g
            .launches
            .front()
            .is_some_and(|t| t.elapsed() > RESTART_WINDOW)
        {
            g.launches.pop_front();
        }
        // 最初の 1 回は再起動に数えない
        if g.launches.len() > max_restarts as usize {
            return false;
        }
        g.launches.push_back(Instant::now());
        true
    }
}

fn log_path(state: &AppState) -> PathBuf {
    state.app_data_dir.join("logs").join("comfyui.log")
}

pub async fn status(state: &AppState) -> ProcessStatus {
    let configured = is_configured(&state.settings_snapshot().await);
    let g = state.supervisor.lock();
    ProcessStatus {
        state: g.state,
        configured,
        message: g.message.clone(),
        log_path: log_path(state).to_string_lossy().to_string(),
    }
}

async fn set_state(state: &AppState, next: ProcessState, message: Option<String>) {
    {
        let mut g = state.supervisor.lock();
        g.state = next;
        g.message = message;
    }
    state.emit_process(status(state).await);
}

/// ComfyUI が応答する状態にする。必要なら起動し、応答するまで待つ。
///
/// 起動が無効か未設定なら何もせず成功を返し、通常の接続エラーの扱いに任せる。
/// `force` は利用者の明示的な操作で、「自動では起動しない」設定でも起動する。
pub async fn ensure_ready(state: &Arc<AppState>, force: bool) -> Result<()> {
    let settings = state.settings_snapshot().await;
    let allowed = if force {
        is_configured(&settings)
    } else {
        is_enabled(&settings)
    };
    if !allowed {
        return Ok(());
    }
    let sup = &state.supervisor;
    let _guard = sup.starting.lock().await;
    let mut startup_failures = 0;

    loop {
        if ping(&settings).await {
            became_ready(state).await;
            return Ok(());
        }
        // 応答がないだけでは起動し直さない。重い処理の最中かもしれない。
        let occupied = match sup.liveness() {
            Liveness::Alive => true,
            _ => port_open(&settings).await,
        };
        if !occupied {
            if sup.lock().user_stopped {
                return Err(AppError::Other("ComfyUI は停止されました".into()));
            }
            if !sup.take_launch_slot(settings.launch.max_restarts) {
                return give_up(
                    state,
                    "ComfyUI が短時間に繰り返し終了したため、再起動を中止しました".into(),
                )
                .await;
            }
            // 前のプロセスが残した子（ffmpeg など）を片付けてから起動する
            if let Some(mut old) = sup.lock().managed.take() {
                old.kill();
            }
            let path = log_path(state);
            match spawn(&settings.launch, &path) {
                Ok(m) => {
                    let pid = m.pid();
                    sup.lock().managed = Some(m);
                    state.log(
                        None,
                        0,
                        "info",
                        &format!("ComfyUI を起動しました (pid={pid})"),
                    );
                }
                Err(e) => return give_up(state, e.to_string()).await,
            }
        }
        set_state(state, ProcessState::Starting, None).await;

        // --- 応答を待つ -------------------------------------------------
        let deadline =
            Instant::now() + Duration::from_secs(settings.launch.ready_timeout_sec.max(1));
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if ping(&settings).await {
                became_ready(state).await;
                return Ok(());
            }
            match sup.liveness() {
                Liveness::Dead(code) => {
                    // 先に手動で起動されていたものとポートが競合して終わった場合は待ち続ける
                    if port_open(&settings).await {
                        sup.lock().managed = None;
                        continue;
                    }
                    startup_failures += 1;
                    if startup_failures >= MAX_STARTUP_FAILURES {
                        return give_up(
                            state,
                            format!(
                                "ComfyUI が起動の途中で終了します（終了コード {}）\n{}",
                                describe_exit(code),
                                log_tail(&log_path(state), 8).join("\n")
                            ),
                        )
                        .await;
                    }
                    break;
                }
                Liveness::Unmanaged if !port_open(&settings).await => break,
                _ => {}
            }
            if Instant::now() >= deadline {
                // 一度も応答していないものだけ止める。応答していたものは
                // 処理中かもしれないので、止めるかどうかは利用者に委ねる。
                {
                    let mut g = sup.lock();
                    if g.managed.as_ref().is_some_and(|m| !m.ready) {
                        if let Some(mut m) = g.managed.take() {
                            m.kill();
                        }
                    }
                }
                return give_up(
                    state,
                    format!(
                        "ComfyUI が {} 秒以内に応答しませんでした。ベース URL（{}）と\
                         起動引数の --port が合っているか確認してください",
                        settings.launch.ready_timeout_sec,
                        settings.normalized_base_url()
                    ),
                )
                .await;
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// 前のジョブで使われた ComfyUI を止める (SPEC §3.6)。続けて `ensure_ready` を呼ぶこと。
///
/// 解放されずに溜まったメモリを、プロセスごと OS に返させるため。
/// 使われたかどうかは履歴で判断する。履歴は ComfyUI の起動で空になるので、
/// ブラウザからの実行や、アプリを開き直す前の実行も数えられる。
/// 止められないときは、理由を記録してそのまま使う。
pub async fn stop_if_used(state: &Arc<AppState>, job_id: &str) {
    let settings = state.settings_snapshot().await;
    if !restarts_each_job(&settings) || !ping(&settings).await {
        return;
    }
    let keep = |why: String| {
        state.log(
            Some(job_id),
            0,
            "warn",
            &format!("ComfyUI を起動し直さずに実行します: {why}"),
        );
    };
    let used = async {
        let client = state.client().await?;
        // キューから履歴へ移る間に見落とさないよう、キューを先に読む
        let queue = client.queue().await?;
        let busy = !queue.running.is_empty() || !queue.pending.is_empty();
        Ok::<_, AppError>((busy, client.has_history().await?))
    };
    match used.await {
        Ok((true, _)) => return keep("ほかの処理が ComfyUI のキューにあります".into()),
        Ok((false, false)) => return,
        Ok((false, true)) => {}
        Err(e) => return keep(format!("状態を確認できません（{e}）")),
    }

    let sup = &state.supervisor;
    let _guard = sup.starting.lock().await;
    // 先に liveness を見るのは、終わったものを止めたことにしないため
    let managed = if sup.liveness() == Liveness::Alive {
        sup.lock().managed.take()
    } else {
        None
    };
    let Some(mut m) = managed else {
        return keep("ComfyClient が起動したものではないため、止められません".into());
    };
    m.kill();
    state.log(
        None,
        0,
        "info",
        "メモリを解放するため、次のジョブの前に ComfyUI を起動し直します",
    );
    // 予定した再起動なので、落ちたときの回数制限には数えない
    sup.lock().launches.clear();
    set_state(state, ProcessState::Unmanaged, None).await;

    let deadline = Instant::now() + EXIT_TIMEOUT;
    while port_open(&settings).await && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn became_ready(state: &Arc<AppState>) {
    let (next, changed) = {
        let mut g = state.supervisor.lock();
        let next = match g.managed.as_mut().map(|m| m.liveness()) {
            Some(Liveness::Alive) => {
                if let Some(m) = g.managed.as_mut() {
                    m.ready = true;
                }
                ProcessState::Running
            }
            _ => {
                // 応答しているのは別のプロセス
                g.managed = None;
                ProcessState::Unmanaged
            }
        };
        (next, g.state != next)
    };
    if changed {
        // 切れた WebSocket の再接続を待たず、すぐ張り直す
        let _ = state.reconnect().await;
        set_state(state, next, None).await;
    }
}

async fn give_up(state: &Arc<AppState>, message: String) -> Result<()> {
    set_state(state, ProcessState::Failed, Some(message.clone())).await;
    Err(AppError::Other(message))
}

/// このアプリが起動した ComfyUI を子プロセスごと止める。
pub async fn stop(state: &Arc<AppState>) -> Result<()> {
    let taken = {
        let mut g = state.supervisor.lock();
        g.user_stopped = true;
        g.managed.take()
    };
    let Some(mut m) = taken else {
        return Err(AppError::Input(
            "この ComfyUI は ComfyClient が起動したものではないため、停止できません".into(),
        ));
    };
    m.kill();
    state.log(None, 0, "info", "ComfyUI を停止しました");
    set_state(state, ProcessState::Unmanaged, None).await;
    state.emit_connection(false, None).await;
    Ok(())
}

/// アプリを閉じるときに、使われていない ComfyUI を止める (SPEC §3.6)。
///
/// 実行中のものは残し、次回起動時に追跡を再開する。使われていないと
/// 確かめられないときも残す。
pub async fn stop_on_exit(state: &Arc<AppState>) {
    if !state.settings_snapshot().await.launch.stop_on_exit
        || state.runner.is_busy()
        || state.supervisor.liveness() != Liveness::Alive
    {
        return;
    }
    let ready = state
        .supervisor
        .lock()
        .managed
        .as_ref()
        .is_some_and(|m| m.ready);
    // 一度も応答していないなら、まだ何も受け付けていない
    if ready {
        let idle = async {
            let queue = state.client().await?.queue().await?;
            Ok::<_, AppError>(queue.running.is_empty() && queue.pending.is_empty())
        };
        if !matches!(
            tokio::time::timeout(EXIT_CHECK_TIMEOUT, idle).await,
            Ok(Ok(true))
        ) {
            return;
        }
    }
    if let Err(e) = stop(state).await {
        log::warn!("ComfyUI を停止できません: {e}");
    }
}

/// 終了の検知と、「アプリの起動時」設定でのアイドル中の再起動を受け持つ。
/// ジョブ実行中の再起動は runner が投入前に `ensure_ready` を呼んで行う。
pub async fn monitor(state: Arc<AppState>) {
    let mut last_alive_check = Instant::now();
    let mut first = true;
    let mut ticker = tokio::time::interval(MONITOR_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // 最初の 1 回はすぐに返る
        ticker.tick().await;
        // 起動処理の最中は任せる
        if state.supervisor.starting.try_lock().is_err() {
            continue;
        }
        let settings = state.settings_snapshot().await;
        let current = state.supervisor.lock().state;

        match state.supervisor.liveness() {
            Liveness::Dead(code)
                if matches!(current, ProcessState::Running | ProcessState::Starting) =>
            {
                let message = format!(
                    "ComfyUI が終了しました（終了コード {}）",
                    describe_exit(code)
                );
                state.log(None, 0, "warn", &message);
                set_state(&state, ProcessState::Exited, Some(message)).await;
                state.emit_connection(false, None).await;
            }
            // 引き継いだものが正常終了した
            Liveness::Unmanaged if current == ProcessState::Running => {
                state.supervisor.lock().managed = None;
                set_state(&state, ProcessState::Unmanaged, None).await;
            }
            // 起動待ちが停止操作で打ち切られたあと、起動が終わった
            Liveness::Alive if current == ProcessState::Starting && ping(&settings).await => {
                became_ready(&state).await;
            }
            _ => {}
        }

        let (idle_restart, failed) = {
            let g = state.supervisor.lock();
            (!g.user_stopped, g.state == ProcessState::Failed)
        };
        if settings.launch.mode == LaunchMode::OnAppStart
            && is_enabled(&settings)
            && idle_restart
            && !failed
            && !state.runner.is_busy()
            && state.supervisor.liveness() != Liveness::Alive
            && (first || last_alive_check.elapsed() > Duration::from_secs(9))
        {
            last_alive_check = Instant::now();
            if let Err(e) = ensure_ready(&state, false).await {
                state.log(None, 0, "error", &e.to_string());
            }
        }
        first = false;
    }
}

/// HTTP の失敗を「ComfyUI がまだ動いている」と見なせるか。
pub async fn still_occupied(state: &AppState) -> bool {
    match state.supervisor.liveness() {
        Liveness::Alive => true,
        Liveness::Dead(_) => false,
        Liveness::Unmanaged => {
            let settings = state.settings_snapshot().await;
            is_enabled(&settings) && port_open(&settings).await
        }
    }
}

pub fn exit_message(code: i32) -> String {
    format!(
        "実行中に ComfyUI が終了しました（終了コード {}）",
        describe_exit(code)
    )
}

// ---------------------------------------------------------------------------
// OS 依存部
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod sys {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Child, Command};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_SHARING_VIOLATION, FILETIME, STILL_ACTIVE,
    };
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_ACP};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
        QueryInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
        CREATE_NO_WINDOW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// PID から開いたプロセス。ハンドルを持つ間、PID は使い回されない。
    pub struct Adopted {
        pid: u32,
        created: u64,
        handle: OwnedHandle,
    }

    impl Adopted {
        pub fn open(pid: u32) -> Option<Self> {
            // SAFETY: 返ったハンドルは OwnedHandle が閉じ、出力先はすべて有効
            unsafe {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if h.is_null() {
                    return None;
                }
                let handle = OwnedHandle::from_raw_handle(h);
                let zero = FILETIME {
                    dwLowDateTime: 0,
                    dwHighDateTime: 0,
                };
                let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
                if GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
                    return None;
                }
                Some(Adopted {
                    pid,
                    created: (u64::from(created.dwHighDateTime) << 32)
                        | u64::from(created.dwLowDateTime),
                    handle,
                })
            }
        }

        pub fn pid(&self) -> u32 {
            self.pid
        }

        pub fn created(&self) -> u64 {
            self.created
        }

        /// 動いていれば `None`。
        pub fn exit_code(&self) -> Option<i32> {
            let mut code = 0;
            // SAFETY: ハンドルは self が保持している
            let ok = unsafe { GetExitCodeProcess(self.handle.as_raw_handle(), &mut code) } != 0;
            (ok && code != STILL_ACTIVE as u32).then_some(code as i32)
        }

        /// 子孫ごと終了させる。Job Object のハンドルは前回のアプリとともに失われている。
        pub fn kill(&self) {
            if self.exit_code().is_some() {
                return;
            }
            let done = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &self.pid.to_string()])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            if let Err(e) = done {
                log::warn!("taskkill を実行できません: {e}");
            }
        }
    }

    pub fn configure(cmd: &mut Command, args: &str) {
        // 引数は .bat に書かれたとおりに渡す
        cmd.raw_arg(args).creation_flags(CREATE_NO_WINDOW);
    }

    /// 他の誰かが書き込み用に開いているか。書き込みを許さない共有モードで開けなければ使用中。
    pub fn is_being_written(path: &Path) -> bool {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            // 確認の一瞬がログの繰り下げと重なっても、名前の変更を妨げない
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(path)
            .is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32))
    }

    pub fn decode_ansi(bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        // ANSI の 1 バイトが UTF-16 で 1 単位を超えることはない
        let mut buf = vec![0u16; bytes.len()];
        // SAFETY: 入出力とも長さを正しく渡している
        let n = unsafe {
            MultiByteToWideChar(
                CP_ACP,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                buf.as_mut_ptr(),
                buf.len() as i32,
            )
        };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    /// 起動したプロセスとその子孫。Job Object で束ねる。
    ///
    /// `KILL_ON_JOB_CLOSE` は付けない。アプリを閉じても ComfyUI を残すため。
    pub struct Tree(Option<OwnedHandle>);

    impl Tree {
        pub fn new(child: &Child) -> Self {
            // SAFETY: 引数は省略可能。返ったハンドルは OwnedHandle が閉じる
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Tree(None);
                }
                let owned = OwnedHandle::from_raw_handle(job);
                if AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
                    log::warn!("ComfyUI を Job Object に入れられませんでした");
                    return Tree(None);
                }
                Tree(Some(owned))
            }
        }

        pub fn kill(&self) {
            if let Some(job) = &self.0 {
                // SAFETY: ハンドルは self が保持している
                unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
            }
        }

        fn pids(&self) -> Vec<u32> {
            const MAX: usize = 256;
            /// JOBOBJECT_BASIC_PROCESS_ID_LIST の可変長部分を固定長にしたもの
            #[repr(C)]
            struct List {
                assigned: u32,
                in_list: u32,
                ids: [usize; MAX],
            }
            let Some(job) = &self.0 else {
                return Vec::new();
            };
            let mut list = List {
                assigned: 0,
                in_list: 0,
                ids: [0; MAX],
            };
            // SAFETY: 構造体の配置は Win32 の定義と同じで、大きさも渡している。
            // 256 個を超えると失敗扱いになるが、入った分は in_list で分かる。
            unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    (&mut list as *mut List).cast(),
                    std::mem::size_of::<List>() as u32,
                    std::ptr::null_mut(),
                );
            }
            list.ids[..(list.in_list as usize).min(MAX)]
                .iter()
                .map(|p| *p as u32)
                .collect()
        }

        /// 同じ実行ファイル名のプロセスが残っているか。
        pub fn contains_image(&self, program: &Path) -> bool {
            let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_lowercase());
            let want = stem(program);
            self.pids()
                .into_iter()
                .filter_map(image_path)
                .any(|p| stem(Path::new(&p)) == want)
        }
    }

    fn image_path(pid: u32) -> Option<String> {
        // SAFETY: 開いたハンドルは必ず閉じ、バッファ長も渡している
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(h);
            (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
        }
    }
}

#[cfg(not(windows))]
mod sys {
    use std::path::Path;
    use std::process::{Child, Command};

    pub fn configure(cmd: &mut Command, args: &str) {
        cmd.args(args.split_whitespace());
    }

    pub struct Adopted;

    impl Adopted {
        pub fn open(_pid: u32) -> Option<Self> {
            None
        }
        pub fn pid(&self) -> u32 {
            0
        }
        pub fn created(&self) -> u64 {
            0
        }
        pub fn exit_code(&self) -> Option<i32> {
            None
        }
        pub fn kill(&self) {}
    }

    pub fn is_being_written(_path: &Path) -> bool {
        false
    }

    pub fn decode_ansi(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).to_string()
    }

    pub struct Tree;

    impl Tree {
        pub fn new(_child: &Child) -> Self {
            Tree
        }
        pub fn kill(&self) {}
        pub fn contains_image(&self, _program: &Path) -> bool {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = r"D:\ComfyUI_windows_portable";

    #[test]
    fn reads_the_only_active_line() {
        let bat = "rem .\\python_embeded\\python.exe -s ComfyUI\\main.py --gpu-only\r\n\
                   .\\python_embeded\\python.exe -s ComfyUI\\main.py --fast fp16_accumulation --output-directory v:/outputs\r\n\
                   \r\npause\r\n";
        let c = parse_bat(bat, DIR).unwrap();
        assert_eq!(c.program, r".\python_embeded\python.exe");
        assert_eq!(
            c.args,
            r"-s ComfyUI\main.py --fast fp16_accumulation --output-directory v:/outputs"
        );
        assert_eq!(c.working_dir, DIR);
        assert!(c.warnings.is_empty());
        assert_eq!(
            resolve_program(&c.program, Path::new(DIR)),
            Path::new(r"D:\ComfyUI_windows_portable\python_embeded\python.exe")
        );
    }

    #[test]
    fn handles_quotes_script_dir_and_continuation() {
        let bat = "@echo off\nset FOO=1\n@\"%~dp0py thon\\python.exe\" main.py ^\n --listen\n";
        let c = parse_bat(bat, DIR).unwrap();
        assert_eq!(c.program, r"D:\ComfyUI_windows_portable\py thon\python.exe");
        assert_eq!(
            c.args.split_whitespace().collect::<Vec<_>>(),
            ["main.py", "--listen"]
        );
        assert_eq!(c.warnings.len(), 1, "set の行は引き継げないと知らせる");
    }

    #[test]
    fn refuses_what_it_cannot_reproduce() {
        for bat in [
            "pause",
            "python main.py\npython main.py --cpu",
            "python main.py %ARGS%",
            "python main.py > log.txt",
            "start python main.py",
        ] {
            assert!(parse_bat(bat, DIR).is_err(), "{bat}");
        }
    }

    #[test]
    fn bare_program_names_are_left_to_path_lookup() {
        assert_eq!(
            resolve_program("python", Path::new(DIR)),
            Path::new("python")
        );
    }

    #[test]
    fn only_local_urls_can_be_launched() {
        let mut s = Settings::default();
        assert!(!is_configured(&s), "コマンドが未設定");
        s.launch.program = "python".into();
        for (url, ok) in [
            ("http://127.0.0.1:8188", true),
            ("http://localhost:8188/", true),
            ("http://[::1]:8188", true),
            ("http://192.168.0.5:8188", false),
        ] {
            s.comfyui.base_url = url.into();
            assert_eq!(is_configured(&s), ok, "{url}");
        }
    }

    #[test]
    fn restarts_are_limited() {
        let sup = Supervisor::default();
        // 初回 + 再起動 2 回まで
        assert!((0..3).all(|_| sup.take_launch_slot(2)));
        assert!(!sup.take_launch_slot(2));
        sup.reset();
        assert!(sup.take_launch_slot(2));
    }

    #[test]
    fn visible_lines_keep_the_latest_progress() {
        let text = "\u{1b}[32m[INFO]\u{1b}[0m a\r\n\r\n\r 10%|#\r 50%|##\r\nb\r\n\r  0%|\r 20%|#";
        assert_eq!(
            visible_lines(text, false),
            ["[INFO] a", " 50%|##", "b", " 20%|#"]
        );
        // 途中から読んだ行は捨てるが、進捗バーなら最新の分は完全に読めている
        assert_eq!(visible_lines("lf\nb\n", true), ["b"]);
        assert_eq!(visible_lines("0%|\r 20%|#", true), [" 20%|#"]);
    }

    #[cfg(windows)]
    #[test]
    fn detects_whether_log_is_being_written() {
        let path = std::env::temp_dir().join(format!("{}.log", crate::util::new_id()));
        assert!(!sys::is_being_written(&path));
        let writer = std::fs::File::create(&path).unwrap();
        assert!(sys::is_being_written(&path));
        drop(writer);
        assert!(!sys::is_being_written(&path));
        std::fs::remove_file(&path).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn recorded_process_must_be_the_same_live_one() {
        let log = std::env::temp_dir().join(format!("{}.log", crate::util::new_id()));
        let found = || recorded_process(&log).map(|p| p.pid());
        assert_eq!(found(), None, "記録がない");

        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        record_pid(&log, child.id()).unwrap();
        assert_eq!(found(), Some(child.id()));

        // 同じ PID でも作成時刻が違えば別のプロセス
        std::fs::write(pid_path(&log), format!("{} 1", child.id())).unwrap();
        assert_eq!(found(), None);

        record_pid(&log, child.id()).unwrap();
        let mut m = Managed {
            process: Process::Adopted(recorded_process(&log).unwrap()),
            ready: true,
        };
        assert_eq!(m.liveness(), Liveness::Alive);
        m.kill();
        child.wait().unwrap();
        assert!(matches!(m.liveness(), Liveness::Dead(_)));
        assert_eq!(found(), None, "終了している");
        std::fs::remove_file(pid_path(&log)).unwrap();
    }

    #[test]
    fn exit_codes_and_ansi() {
        assert_eq!(describe_exit(1), "1");
        assert_eq!(describe_exit(0xC000_0005_u32 as i32), "0xC0000005");
        assert_eq!(
            strip_ansi("\u{1b}[1m\u{1b}[31m[ERROR]\u{1b}[0m x"),
            "[ERROR] x"
        );
    }
}
