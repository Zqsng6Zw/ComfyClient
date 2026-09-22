import { Fragment, useCallback, useEffect, useState } from "react";
import * as api from "../api";
import {
  FAILURE_LABELS,
  RETRYABLE,
  formatDateTime,
  formatDuration,
  formatTime,
  stateClass,
  stateLabel,
  valueToDisplay,
} from "../format";
import ParamForm from "./ParamForm";
import { useToast } from "./Toasts";
import type { Job, JobDetail as Detail, JobTemplate, ParamValues } from "../types";

interface Props {
  jobId: string | null;
  onChanged: () => void;
  onClose: () => void;
}

type Section = "overview" | "params" | "outputs" | "logs" | "prompt";

export default function JobDetail({ jobId, onChanged, onClose }: Props) {
  const toast = useToast();
  const [detail, setDetail] = useState<Detail | null>(null);
  const [draft, setDraft] = useState<ParamValues>({});
  const [dirty, setDirty] = useState(false);
  const [open, setOpen] = useState<Record<Section, boolean>>({
    overview: true,
    params: true,
    outputs: true,
    logs: false,
    prompt: false,
  });
  const [prompt, setPrompt] = useState<unknown>(null);
  /** 出力 URL → data URI。null は「読めなかった／大きすぎる」を表す。 */
  const [previews, setPreviews] = useState<Record<string, string | null>>({});

  const load = useCallback(async () => {
    if (!jobId) {
      setDetail(null);
      return;
    }
    try {
      const d = await api.getJobDetail(jobId);
      setDetail(d);
      setDraft(d.job.paramValues);
      setDirty(false);
    } catch (e) {
      toast.error(api.errText(e));
    }
  }, [jobId, toast]);

  useEffect(() => {
    void load();
  }, [load]);

  // 出力は WebView から直接読めないので、コア経由で data URI にして取り込む。
  useEffect(() => {
    const items = detail?.outputs ?? [];
    let cancelled = false;
    for (const o of items) {
      if (o.media !== "image" && o.media !== "video") continue;
      if (!o.url) continue;
      api
        .fetchPreview(o.url)
        .then((d) => {
          if (!cancelled) setPreviews((p) => ({ ...p, [o.url]: d }));
        })
        .catch(() => {
          if (!cancelled) setPreviews((p) => ({ ...p, [o.url]: null }));
        });
    }
    return () => {
      cancelled = true;
    };
  }, [detail?.outputs]);

  // 実行中は状態が変わるのでイベントで追従する
  useEffect(() => {
    if (!jobId) return;
    const un = api.onJobUpdated((j) => {
      if (j.id !== jobId) return;
      setDetail((d) => (d ? { ...d, job: j } : d));
      if (j.state === "completed") void load();
    });
    return () => {
      void un.then((f) => f());
    };
  }, [jobId, load]);

  if (!jobId) return null;
  if (!detail) {
    return (
      <div className="pane detail">
        <div className="pane-header">
          ジョブ詳細<span className="spacer" />
          <button className="ghost" onClick={onClose}>
            ✕
          </button>
        </div>
        <div className="empty-state">読み込み中…</div>
      </div>
    );
  }

  const { job, template, logs, outputs, templateOutdated } = detail;
  const editable = job.state !== "running";

  const save = async () => {
    try {
      await api.updateJob({ id: job.id, paramValues: draft });
      setDirty(false);
      toast.success("保存しました");
      onChanged();
      void load();
    } catch (e) {
      toast.error(api.errText(e));
    }
  };

  const showPrompt = async () => {
    const next = !open.prompt;
    setOpen({ ...open, prompt: next });
    if (next && prompt === null) {
      try {
        setPrompt(await api.previewPrompt(job.id));
      } catch (e) {
        setPrompt({ error: api.errText(e) });
      }
    }
  };

  const act = async (fn: () => Promise<unknown>, msg: string) => {
    try {
      await fn();
      toast.success(msg);
      onChanged();
      void load();
    } catch (e) {
      toast.error(api.errText(e));
    }
  };

  return (
    <div className="pane detail">
      <div className="pane-header">
        ジョブ詳細
        <span className="spacer" />
        <button className="ghost" onClick={onClose} title="閉じる">
          ✕
        </button>
      </div>

      <div className="pane-body">
        {/* --- 概要 --- */}
        <Section
          id="overview"
          title="概要"
          open={open.overview}
          toggle={() => setOpen({ ...open, overview: !open.overview })}
        >
          {job.state === "unknown" && (
            <div className="warn-banner">
              前回の終了時に実行中でしたが、成否を確認できませんでした。
              出力を確認したうえで、成功として確定するか未実行に戻してください。
              <div style={{ marginTop: 6, display: "flex", gap: 6 }}>
                <button onClick={() => act(() => api.confirmJobs([job.id], true), "成功として確定しました")}>
                  成功として確定
                </button>
                <button onClick={() => act(() => api.resetJobs([job.id]), "未実行に戻しました")}>
                  未実行に戻す
                </button>
              </div>
            </div>
          )}

          {templateOutdated && (
            <div className="warn-banner">
              参照元テンプレートが更新されています。このジョブは作成時点の定義で実行されます。
              <div style={{ marginTop: 6 }}>
                <button onClick={() => act(() => api.rebaseJob(job.id), "最新定義でジョブを作成しました")}>
                  最新定義で作り直す
                </button>
              </div>
            </div>
          )}

          <dl className="kv">
            <dt>状態</dt>
            <dd>
              <span className={`badge ${stateClass(job)}`}>{stateLabel(job)}</span>
            </dd>
            <dt>名前</dt>
            <dd>{job.name}</dd>
            <dt>テンプレート</dt>
            <dd>{job.templateName}</dd>
            <dt>作成</dt>
            <dd>{formatDateTime(job.createdAt)}</dd>
            {job.startedAt && (
              <>
                <dt>開始</dt>
                <dd>{formatDateTime(job.startedAt)}</dd>
              </>
            )}
            {job.finishedAt && (
              <>
                <dt>終了</dt>
                <dd>{formatDateTime(job.finishedAt)}</dd>
              </>
            )}
            {job.durationMs !== undefined && (
              <>
                <dt>所要時間</dt>
                <dd>{formatDuration(job.durationMs)}</dd>
              </>
            )}
            <dt>試行</dt>
            <dd>
              {job.attempt} / {job.maxRetry}
            </dd>
            {job.promptId && (
              <>
                <dt>prompt_id</dt>
                <dd className="mono">{job.promptId}</dd>
              </>
            )}
          </dl>

          {job.errorMessage && (
            <div style={{ marginTop: 8 }}>
              {job.failureKind && (
                <div style={{ marginBottom: 3 }}>
                  <span className="badge failure">{FAILURE_LABELS[job.failureKind]}</span>{" "}
                  {!RETRYABLE[job.failureKind] && (
                    <span style={{ fontSize: 11, color: "var(--fg-faint)" }}>
                      この種類の失敗はリトライされません
                    </span>
                  )}
                </div>
              )}
              <div className="err-text">{job.errorMessage}</div>
            </div>
          )}

          {job.deletedAt && (
            <div className="warn-banner">
              このジョブはごみ箱にあります。実行するには元に戻してください。
              <div style={{ marginTop: 6 }}>
                <button onClick={() => act(() => api.restoreJobs([job.id]), "元に戻しました")}>
                  ↩ 元に戻す
                </button>
              </div>
            </div>
          )}

          <div style={{ display: "flex", gap: 6, marginTop: 10, flexWrap: "wrap" }}>
            <button
              className="primary"
              disabled={job.state === "running" || !!job.deletedAt}
              onClick={() => act(() => api.runJobs([job.id]), "実行キューに追加しました")}
            >
              ▶ 実行
            </button>
            <button onClick={() => act(() => api.duplicateJobs([job.id], 1), "複製しました")}>
              複製
            </button>
            <button
              disabled={job.state === "running"}
              onClick={() => act(() => api.resetJobs([job.id]), "未実行に戻しました")}
            >
              未実行に戻す
            </button>
          </div>
        </Section>

        {/* --- パラメータ --- */}
        <Section
          id="params"
          title={`パラメータ (${template.parameters.length})`}
          open={open.params}
          toggle={() => setOpen({ ...open, params: !open.params })}
        >
          {!editable && (
            <div className="hint" style={{ marginBottom: 6 }}>
              実行中のため読み取り専用です。
            </div>
          )}
          <ParamForm
            template={template}
            values={draft}
            disabled={!editable}
            onChange={(v) => {
              setDraft(v);
              setDirty(true);
            }}
          />
          {job.resolvedValues && (
            <ResolvedValues template={template} job={job} />
          )}
          {dirty && (
            <div style={{ display: "flex", gap: 6 }}>
              <button className="primary" onClick={save}>
                保存
              </button>
              <button
                onClick={() => {
                  setDraft(job.paramValues);
                  setDirty(false);
                }}
              >
                取り消し
              </button>
            </div>
          )}
        </Section>

        {/* --- 出力 --- */}
        {outputs.length > 0 && (
          <Section
            id="outputs"
            title={`出力 (${outputs.length})`}
            open={open.outputs}
            toggle={() => setOpen({ ...open, outputs: !open.outputs })}
          >
            <div className="thumbs">
              {outputs.map((o, i) => {
                const src = previews[o.url];
                const pending = src === undefined && (o.media === "image" || o.media === "video");
                return (
                  <div
                    key={`${o.nodeId}-${o.filename}-${i}`}
                    className="thumb"
                    title={`${o.subfolder ? o.subfolder + "/" : ""}${o.filename}\nクリックでブラウザ表示`}
                    onClick={() => void api.openUrl(o.url)}
                  >
                    {src && o.media === "image" ? (
                      <img src={src} alt={o.filename} />
                    ) : src && o.media === "video" ? (
                      <video src={src} muted preload="metadata" />
                    ) : (
                      <div className="file">{pending ? "読み込み中…" : o.filename}</div>
                    )}
                  </div>
                );
              })}
            </div>
          </Section>
        )}

        {/* --- ログ --- */}
        <Section
          id="logs"
          title={`実行ログ (${logs.length})`}
          open={open.logs}
          toggle={() => setOpen({ ...open, logs: !open.logs })}
        >
          {logs.length === 0 ? (
            <div className="hint">まだログはありません。</div>
          ) : (
            logs.map((l, i) => (
              <div key={i} className={`logline ${l.level}`}>
                <span className="t">{formatTime(l.at)}</span>
                <span className="m">{l.message}</span>
              </div>
            ))
          )}
        </Section>

        {/* --- 解決済みプロンプト --- */}
        <div className="section">
          <h3 onClick={showPrompt}>
            <span>{open.prompt ? "▾" : "▸"}</span> 解決済みプロンプト (JSON)
          </h3>
          {open.prompt && (
            <div className="content">
              <pre className="json mono">{JSON.stringify(prompt, null, 2)}</pre>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * 実行時に確定した値を出す。指定が `ランダム` のシードが実際に何だったかは
 * `paramValues` には残らないので、ここでしか分からない。
 */
function ResolvedValues({ template, job }: { template: JobTemplate; job: Job }) {
  const rows = template.parameters
    .filter((p) => {
      const resolved = job.resolvedValues?.[p.id];
      if (resolved === undefined) return false;
      // 指定と同じ値なら出しても情報が増えない
      return JSON.stringify(resolved) !== JSON.stringify(job.paramValues[p.id]);
    })
    .map((p) => [p.label, valueToDisplay(job.resolvedValues![p.id])] as const);

  if (rows.length === 0) return null;

  return (
    <div style={{ marginTop: 10 }}>
      <div
        style={{
          fontSize: 11,
          color: "var(--fg-faint)",
          borderBottom: "1px solid var(--border)",
          paddingBottom: 2,
          marginBottom: 5,
        }}
      >
        実行時に確定した値
      </div>
      <dl className="kv">
        {rows.map(([label, text]) => (
          <Fragment key={label}>
            <dt>{label}</dt>
            <dd className="mono">{text}</dd>
          </Fragment>
        ))}
      </dl>
    </div>
  );
}

function Section({
  title,
  open,
  toggle,
  children,
}: {
  id: Section;
  title: string;
  open: boolean;
  toggle: () => void;
  children: React.ReactNode;
}) {
  return (
    <div className="section">
      <h3 onClick={toggle}>
        <span>{open ? "▾" : "▸"}</span> {title}
      </h3>
      {open && <div className="content">{children}</div>}
    </div>
  );
}
