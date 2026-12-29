import type {
  FailureKind,
  Job,
  JobState,
  JobTemplate,
  ParamType,
  ParamValues,
  SeedValue,
} from "./types";

export function stateLabel(job: Job): string {
  switch (job.state) {
    case "pending":
      return "未実行";
    case "running":
      return "実行中";
    case "unknown":
      return "要確認";
    case "completed":
      return job.result === "success" ? "成功" : "失敗";
  }
}

export function stateClass(job: Job): string {
  if (job.state === "completed") {
    return job.result === "success" ? "success" : "failure";
  }
  return job.state;
}

export const STATE_LABELS: Record<JobState, string> = {
  pending: "未実行",
  running: "実行中",
  completed: "実行完了",
  unknown: "要確認",
};

export const FAILURE_LABELS: Record<FailureKind, string> = {
  validation: "検証エラー",
  connection: "接続エラー",
  runtime: "実行エラー",
  interrupted: "中断",
  unknown: "判定不能",
};

/** SPEC §3.4: 検証エラーと中断はリトライされない。UI でもそれを明示する。 */
export const RETRYABLE: Record<FailureKind, boolean> = {
  validation: false,
  connection: true,
  runtime: true,
  interrupted: false,
  unknown: true,
};

export function formatDateTime(iso?: string): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

export function formatTime(iso?: string): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

export function formatDuration(ms?: number): string {
  if (ms === undefined || ms === null) return "";
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s}秒`;
  const m = Math.floor(s / 60);
  const rs = s % 60;
  if (m < 60) return `${m}分${String(rs).padStart(2, "0")}秒`;
  const h = Math.floor(m / 60);
  return `${h}時間${String(m % 60).padStart(2, "0")}分`;
}

/** seed 値は {"mode":"fixed","value":N} 形式。表示用に読みやすくする。 */
export function seedToDisplay(v: unknown): string {
  const s = asSeed(v);
  switch (s.mode) {
    case "random":
      return "ランダム";
    case "increment":
      return `連番 (${s.value ?? 0}〜)`;
    case "decrement":
      return `逆連番 (${s.value ?? 0}〜)`;
    default:
      return String(s.value ?? 0);
  }
}

export function asSeed(v: unknown): SeedValue {
  if (typeof v === "number") return { mode: "fixed", value: v };
  if (typeof v === "string") {
    const n = Number(v.trim());
    if (Number.isFinite(n)) return { mode: "fixed", value: n };
  }
  if (v && typeof v === "object" && "mode" in v) return v as SeedValue;
  return { mode: "random" };
}

export function valueToDisplay(v: unknown): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "string") return v;
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  if (Array.isArray(v)) return v.join(", ");
  if (typeof v === "object" && "mode" in (v as object)) return seedToDisplay(v);
  return JSON.stringify(v);
}

export function baseName(p: string): string {
  const s = p.replace(/\\/g, "/");
  return s.slice(s.lastIndexOf("/") + 1);
}

/**
 * 名前を入力しなかったジョブの名前。パスの値があればファイル名を付ける (SPEC §9.2)。
 * バッチ生成の `{suffix}` と同じく、ファイルが無いときだけフォルダを使う。
 */
export function autoJobName(tpl: JobTemplate, values: ParamValues): string {
  const names = (types: ParamType[]) =>
    tpl.parameters
      .filter((p) => types.includes(p.type))
      .sort((a, b) => a.order - b.order)
      .map((p) => values[p.id] ?? p.default)
      .map((v) => (typeof v === "string" ? baseName(v.trim().replace(/[\\/]+$/, "")) : ""))
      .filter(Boolean)
      .join(" + ");
  const suffix = names(["filePath", "comfyInputFile"]) || names(["dirPath"]);
  return suffix ? `${tpl.name} ${suffix}` : tpl.name;
}

/**
 * ピン留めパラメータの値をリスト列に出すための短縮表示 (SPEC §8.2)。
 *
 * 実行済みなら確定値を優先する。`random` 指定のシードは指定のままだと
 * 一覧が「ランダム」だらけになり、ジョブ同士を見分けられないため。
 */
export function pinnedDisplay(job: Job, id: string): string {
  const v = job.resolvedValues?.[id] ?? job.paramValues[id];
  // パスは末尾のファイル名だけ見せた方が比較しやすい
  if (typeof v === "string" && /[\\/]/.test(v)) return baseName(v);
  return valueToDisplay(v);
}
