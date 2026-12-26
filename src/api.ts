// Rust コマンドの薄いラッパ。UI からは必ずここを経由する。

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AppPaths,
  BatchPreview,
  BatchRequest,
  ConnectionStatus,
  ImportInfo,
  ImportOutcome,
  InputSpec,
  Job,
  JobDetail,
  JobFilter,
  JobTemplate,
  LaunchCommand,
  LogEvent,
  ParamSuggestion,
  ParamValues,
  ProcessStatus,
  ProgressEvent,
  QueueStatus,
  Settings,
  TemplateSummary,
} from "./types";

// --- 設定 ------------------------------------------------------------------

export const getSettings = () => invoke<Settings>("get_settings");
export const updateSettings = (next: Settings) =>
  invoke<Settings>("update_settings", { next });
export const setStopOnFailure = (value: boolean) =>
  invoke<Settings>("set_stop_on_failure", { value });
export const testConnection = () => invoke<ConnectionStatus>("test_connection");
export const connectionStatus = () =>
  invoke<ConnectionStatus>("connection_status");
export const appPaths = () => invoke<AppPaths>("app_paths");

// --- ComfyUI の起動と停止 --------------------------------------------------

export const comfyProcessStatus = () =>
  invoke<ProcessStatus>("comfy_process_status");
/** 自動起動した ComfyUI の直近のログ（古い順）。表示するものが無ければ空。 */
export const comfyRecentLog = () => invoke<string[]>("comfy_recent_log");
/** 起動を始める。完了は onProcess で届く。 */
export const comfyStart = () => invoke<void>("comfy_start");
export const comfyStop = () => invoke<void>("comfy_stop");
export const readLaunchBat = (path: string) =>
  invoke<LaunchCommand>("read_launch_bat", { path });

// --- テンプレート ----------------------------------------------------------

export const listTemplates = () => invoke<TemplateSummary[]>("list_templates");
export const getTemplate = (id: string) =>
  invoke<JobTemplate>("get_template", { id });
export const saveTemplate = (tpl: JobTemplate) =>
  invoke<TemplateSummary>("save_template", { tpl });
/** テンプレートをごみ箱へ移す。戻り値のパスを restoreTemplate に渡せば戻せる。 */
export const deleteTemplate = (id: string) =>
  invoke<string>("delete_template", { id });
export const restoreTemplate = (trashPath: string) =>
  invoke<TemplateSummary>("restore_template", { trashPath });
export const emptyTemplateTrash = () => invoke<number>("empty_template_trash");
export const duplicateTemplate = (id: string) =>
  invoke<TemplateSummary>("duplicate_template", { id });
export const importWorkflow = (path: string, name?: string) =>
  invoke<JobTemplate>("import_workflow", { path, name });
export const suggestParameters = (templateId: string) =>
  invoke<ParamSuggestion[]>("suggest_parameters", { templateId });
export const fetchObjectInfo = () =>
  invoke<Record<string, unknown> | null>("fetch_object_info");
/** 基本ソースが使うノードの入力仕様。ComfyUI 未接続なら空配列。 */
export const fetchInputSpecs = (source: Record<string, unknown>) =>
  invoke<InputSpec[]>("fetch_input_specs", { source });

// --- ジョブ ----------------------------------------------------------------

export const listJobs = (filter?: JobFilter) =>
  invoke<Job[]>("list_jobs", { filter: filter ?? null });
export const getJob = (id: string) => invoke<Job>("get_job", { id });
export const getJobDetail = (id: string) =>
  invoke<JobDetail>("get_job_detail", { id });
export const createJob = (input: {
  name?: string;
  templateId: string;
  paramValues: ParamValues;
  maxRetry?: number;
  priority?: number;
}) => invoke<Job>("create_job", { input });
export const updateJob = (edit: {
  id: string;
  name?: string;
  paramValues?: ParamValues;
  maxRetry?: number;
  priority?: number;
}) => invoke<Job>("update_job", { edit });
/**
 * ジョブを複製する。既定では指定をそのまま写す。
 *
 * `rerollSeeds` はランダム指定のシードを複製ごとに抽選して固定値に変える。
 * 指定を書き換える破壊的な操作なので、呼び出し側が明示したときだけ行う。
 */
export const duplicateJobs = (
  ids: string[],
  count = 1,
  rerollSeeds = false,
) => invoke<number>("duplicate_jobs", { req: { ids, count, rerollSeeds } });
/** ジョブをごみ箱へ入れる（論理削除）。`restoreJobs` で取り消せる。 */
export const deleteJobs = (ids: string[]) =>
  invoke<number>("delete_jobs", { ids });
export const restoreJobs = (ids: string[]) =>
  invoke<number>("restore_jobs", { ids });
/** 完全に削除する。取り消せない。 */
export const purgeJobs = (ids: string[]) =>
  invoke<number>("purge_jobs", { ids });
export const emptyJobTrash = () => invoke<number>("empty_job_trash");
export const trashedJobCount = () => invoke<number>("trashed_job_count");
export const resetJobs = (ids: string[]) =>
  invoke<number>("reset_jobs", { ids });
export const confirmJobs = (ids: string[], success: boolean) =>
  invoke<number>("confirm_jobs", { ids, success });
export const rebaseJob = (id: string) => invoke<Job>("rebase_job", { id });
export const jobCounts = () => invoke<Record<string, number>>("job_counts");
export const validateJob = (id: string) =>
  invoke<string[]>("validate_job", { id });
export const previewPrompt = (id: string) =>
  invoke<unknown>("preview_prompt", { id });

// --- 実行 ------------------------------------------------------------------

export const runJobs = (ids: string[]) => invoke<number>("run_jobs", { ids });
export const runPending = () => invoke<number>("run_pending");
export const stopRun = (immediate: boolean) =>
  invoke<void>("stop_run", { immediate });
export const interruptCurrent = () => invoke<void>("interrupt_current");
export const queueStatus = () => invoke<QueueStatus>("queue_status");
export const recheckRunning = () => invoke<void>("recheck_running");

// --- バッチ生成 ------------------------------------------------------------

export const batchPreview = (req: BatchRequest) =>
  invoke<BatchPreview>("batch_preview", { req });
export const batchCreate = (req: BatchRequest) =>
  invoke<number>("batch_create", { req });
export const scanFolder = (
  dir: string,
  pattern?: string,
  recursive?: boolean,
) => invoke<string[]>("scan_folder", { dir, pattern, recursive });

// --- 書き出しと取り込み (SPEC §11) -----------------------------------------

/** 取り込む前に中身だけを見て種別を調べる。読めない JSON はここで弾かれる。 */
export const inspectImport = (path: string) =>
  invoke<ImportInfo>("inspect_import", { path });
/** 種別を中身から判定して取り込む。基本ソースはテンプレートとして入る。 */
export const importFile = (path: string) =>
  invoke<ImportOutcome>("import_file", { path });
/** テンプレートを書き出す。1 件なら *.jobtemplate.json と同じ形になる。 */
export const exportTemplates = (ids: string[], path: string) =>
  invoke<number>("export_templates", { ids, path });
/** ジョブを書き出す。作成時点のテンプレートも同じファイルに入る。 */
export const exportJobs = (ids: string[], path: string) =>
  invoke<number>("export_jobs", { ids, path });

// --- ファイル --------------------------------------------------------------

export const openPath = (path: string) => invoke<void>("open_path", { path });
export const openUrl = (url: string) => invoke<void>("open_url", { url });
/** 出力ファイルを data URI として取得する。大きすぎる／取得できない場合は null。 */
export const fetchPreview = (url: string) =>
  invoke<string | null>("fetch_preview", { url });
export const revealPath = (path: string) =>
  invoke<void>("reveal_path", { path });
export const pathExists = (path: string, directory?: boolean) =>
  invoke<boolean>("path_exists", { path, directory });

// --- イベント --------------------------------------------------------------

export const onJobUpdated = (cb: (job: Job) => void): Promise<UnlistenFn> =>
  listen<Job>("job-updated", (e) => cb(e.payload));
export const onJobsInvalidated = (cb: () => void): Promise<UnlistenFn> =>
  listen("jobs-invalidated", () => cb());
export const onQueueChanged = (
  cb: (s: QueueStatus) => void,
): Promise<UnlistenFn> => listen<QueueStatus>("queue-changed", (e) => cb(e.payload));
export const onProgress = (
  cb: (p: ProgressEvent) => void,
): Promise<UnlistenFn> => listen<ProgressEvent>("job-progress", (e) => cb(e.payload));
export const onConnection = (
  cb: (s: ConnectionStatus) => void,
): Promise<UnlistenFn> =>
  listen<ConnectionStatus>("connection-changed", (e) => cb(e.payload));
export const onProcess = (
  cb: (s: ProcessStatus) => void,
): Promise<UnlistenFn> =>
  listen<ProcessStatus>("comfy-process-changed", (e) => cb(e.payload));
export const onLog = (cb: (l: LogEvent) => void): Promise<UnlistenFn> =>
  listen<LogEvent>("app-log", (e) => cb(e.payload));

/** Rust 側のエラーは文字列で届く。UI で表示できる形に均す。 */
export function errText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return String(e);
}
