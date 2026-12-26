// Rust 側 (src-tauri/src/model.rs, settings.rs, batch.rs) と対応する型定義。
// 追加・変更するときは両側を揃えること。

export type JobState = "pending" | "running" | "completed" | "unknown";
export type JobResultValue = "success" | "failure";
export type FailureKind =
  | "validation"
  | "connection"
  | "runtime"
  | "interrupted"
  | "unknown";

export type ParamType =
  | "string"
  | "text"
  | "int"
  | "float"
  | "bool"
  | "enum"
  | "seed"
  | "color"
  | "filePath"
  | "dirPath"
  | "comfyInputFile";

export type ColorFormat = "hex" | "hexNoHash" | "rgbTuple";
export type SeedMode = "fixed" | "random" | "increment" | "decrement";

export interface SeedValue {
  mode: SeedMode;
  value?: number;
}

export interface ParamOptions {
  min?: number;
  max?: number;
  step?: number;
  precision?: number;
  maxLength?: number;
  pattern?: string;
  rows?: number;
  choices?: string[];
  extensions?: string[];
  mustExist?: boolean;
  format?: ColorFormat;
}

export interface ParamDef {
  id: string;
  pointer: string;
  label: string;
  type: ParamType;
  required: boolean;
  default?: unknown;
  group?: string;
  order: number;
  pinned: boolean;
  options: ParamOptions;
}

export interface TemplateDefaults {
  maxRetry?: number;
}

export interface JobTemplate {
  formatVersion: number;
  id: string;
  name: string;
  description?: string;
  createdAt: string;
  updatedAt: string;
  source: Record<string, unknown>;
  parameters: ParamDef[];
  defaults: TemplateDefaults;
}

export interface TemplateSummary {
  id: string;
  name: string;
  description?: string;
  createdAt: string;
  updatedAt: string;
  parameterCount: number;
  nodeCount: number;
  brokenPointers: string[];
  filePath: string;
}

export type ParamValues = Record<string, unknown>;

export interface Job {
  id: string;
  name: string;
  templateId: string;
  templateName: string;
  /** 利用者の指定。実行しても書き換わらない（seed の random は random のまま） */
  paramValues: ParamValues;
  /** 実行時に確定した値。random シードの抽選結果などが入る */
  resolvedValues?: ParamValues;
  resolvedPrompt?: unknown;
  state: JobState;
  result?: JobResultValue;
  failureKind?: FailureKind;
  promptId?: string;
  clientId?: string;
  attempt: number;
  maxRetry: number;
  priority: number;
  errorMessage?: string;
  outputs?: unknown;
  createdAt: string;
  updatedAt: string;
  startedAt?: string;
  finishedAt?: string;
  durationMs?: number;
  /** ごみ箱に入れた時刻。未設定なら通常のジョブ */
  deletedAt?: string;
}

export interface JobFilter {
  states?: JobState[];
  results?: JobResultValue[];
  templateIds?: string[];
  search?: string;
  createdFrom?: string;
  createdTo?: string;
  /** true ならごみ箱の中身だけを返す */
  trashed?: boolean;
  sortBy?: string;
  sortDesc?: boolean;
  limit?: number;
  offset?: number;
}

export interface OutputItem {
  nodeId: string;
  filename: string;
  subfolder: string;
  type: string;
  url: string;
  media: "image" | "video" | "audio" | "file";
}

export interface JobLogEntry {
  attempt: number;
  level: string;
  message: string;
  at: string;
}

export interface JobDetail {
  job: Job;
  template: JobTemplate;
  logs: JobLogEntry[];
  outputs: OutputItem[];
  templateOutdated: boolean;
}

export interface QueueStatus {
  active: string[];
  queued: string[];
  running: boolean;
  stopping: boolean;
}

export interface ConnectionStatus {
  httpOk: boolean;
  wsOk: boolean;
  apiPrefix: string;
  queueRemaining?: number;
  message?: string;
}

export interface ProgressEvent {
  jobId: string;
  value: number;
  max: number;
  node?: string;
}

export interface LogEvent {
  jobId?: string;
  level: string;
  message: string;
  at: string;
}

// --- 設定 (SPEC §10) -------------------------------------------------------

export type ApiPrefixMode = "auto" | "none" | "api";

export type LaunchMode = "off" | "onRun" | "onAppStart";

/** .bat から読み取った起動コマンド */
export interface LaunchCommand {
  program: string;
  args: string;
  workingDir: string;
  warnings: string[];
}

export interface ProcessStatus {
  state: "unmanaged" | "starting" | "running" | "exited" | "failed";
  configured: boolean;
  message?: string | null;
  logPath: string;
}

export interface Settings {
  comfyui: {
    baseUrl: string;
    apiPrefix: ApiPrefixMode;
    requestTimeoutSec: number;
  };
  launch: {
    mode: LaunchMode;
    program: string;
    args: string;
    workingDir: string;
    readyTimeoutSec: number;
    maxRestarts: number;
    restartEachJob: boolean;
    stopOnExit: boolean;
  };
  polling: { historyIntervalMs: number };
  retry: {
    maxRetry: number;
    backoffConnection: number[];
    backoffRuntime: number[];
  };
  execution: { lookahead: number; stopOnFailure: boolean };
  paths: { templatesDir?: string | null; normalizeSeparator: boolean };
  batch: { maxGenerate: number };
  ui: { hideCompletedByDefault: boolean };
}

// --- バッチ生成 (SPEC §9) --------------------------------------------------

export type AxisSource =
  | { kind: "list"; values: unknown[] }
  | { kind: "numberRange"; start: number; end: number; step: number }
  | { kind: "folderScan"; dir: string; pattern?: string; recursive: boolean }
  | { kind: "randomSeed"; count: number; min?: number; max?: number }
  | { kind: "sequentialSeed"; base: number; count: number; step?: number };

export interface BatchAxis {
  parameterId: string;
  source: AxisSource;
}

export interface BatchRequest {
  templateId: string;
  baseValues: ParamValues;
  axes: BatchAxis[];
  namePattern?: string;
  maxRetry?: number;
  priority?: number;
}

export interface AxisPreview {
  parameterId: string;
  label: string;
  count: number;
  samples: unknown[];
}

export interface BatchPreviewRow {
  index: number;
  name: string;
  values: ParamValues;
}

export interface BatchPreview {
  total: number;
  axes: AxisPreview[];
  rows: BatchPreviewRow[];
  limit: number;
  exceedsLimit: boolean;
}

export interface ParamSuggestion {
  pointer: string;
  nodeId: string;
  classType: string;
  nodeTitle?: string;
  inputName: string;
  currentValue: unknown;
  suggestedType: ParamType;
}

/** ComfyUI が `/object_info` で申告する 1 入力の仕様 (SPEC §5.5) */
export interface InputSpec {
  pointer: string;
  classType: string;
  inputName: string;
  /** 選択肢つきの入力（combo）でのみ設定される */
  choices?: string[];
  typeName?: string;
  min?: number;
  max?: number;
  step?: number;
  multiline: boolean;
  tooltip?: string;
}

// --- 書き出しと取り込み (SPEC §11) -----------------------------------------

/** 取り込もうとしている JSON の種別。中身から判定される */
export type ImportKind = "source" | "template" | "templates" | "jobs";

export interface ImportInfo {
  kind: ImportKind;
  /** 表示用のファイル名 */
  name: string;
  templateCount: number;
  jobCount: number;
}

export interface ImportOutcome {
  kind: ImportKind;
  templatesAdded: number;
  /** 同じ内容が既にあったため飛ばした数 */
  templatesSkipped: number;
  jobsAdded: number;
  /** 追加したテンプレートの ID */
  templateIds: string[];
}

export interface AppPaths {
  appDataDir: string;
  templatesDir: string;
  databasePath: string;
  settingsPath: string;
}
