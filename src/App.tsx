import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import * as api from "./api";
import { STATE_LABELS } from "./format";
import BatchDialog from "./components/BatchDialog";
import JobDetail from "./components/JobDetail";
import JobTable from "./components/JobTable";
import NewJobDialog from "./components/NewJobDialog";
import RepeatDialog from "./components/RepeatDialog";
import SettingsDialog from "./components/SettingsDialog";
import TemplateEditor from "./components/TemplateEditor";
import { ToastProvider, useToast } from "./components/Toasts";
import type {
  ConnectionStatus,
  Job,
  JobState,
  JobTemplate,
  ParamDef,
  ProgressEvent,
  QueueStatus,
  Settings,
  TemplateSummary,
} from "./types";

export default function App() {
  return (
    <ToastProvider>
      <Shell />
    </ToastProvider>
  );
}

const ALL_STATES: JobState[] = ["pending", "running", "completed", "unknown"];

function Shell() {
  const toast = useToast();

  const [settings, setSettings] = useState<Settings | null>(null);
  const [templates, setTemplates] = useState<TemplateSummary[]>([]);
  const [templateDetail, setTemplateDetail] = useState<JobTemplate | null>(null);
  const [selectedTemplate, setSelectedTemplate] = useState<string | null>(null);

  const [jobs, setJobs] = useState<Job[]>([]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const [detailOpen, setDetailOpen] = useState(true);

  const [states, setStates] = useState<Set<JobState>>(new Set(ALL_STATES));
  const [trashView, setTrashView] = useState(false);
  const [trashCount, setTrashCount] = useState(0);
  const [search, setSearch] = useState("");
  const [onlyThisTemplate, setOnlyThisTemplate] = useState(false);
  const [sortBy, setSortBy] = useState("created_at");
  const [sortDesc, setSortDesc] = useState(true);

  const [queue, setQueue] = useState<QueueStatus>({
    active: [],
    queued: [],
    running: false,
    stopping: false,
  });
  const [conn, setConn] = useState<ConnectionStatus | null>(null);
  const [progress, setProgress] = useState<Record<string, ProgressEvent>>({});

  const [dialog, setDialog] = useState<
    | null
    | { kind: "settings" }
    | { kind: "newJob"; templateId: string }
    | { kind: "batch"; templateId: string }
    | { kind: "editTemplate"; templateId?: string; draft?: JobTemplate }
    | { kind: "repeat"; jobs: Job[] }
  >(null);

  // --- 読み込み ------------------------------------------------------------

  const reloadTemplates = useCallback(async () => {
    try {
      setTemplates(await api.listTemplates());
    } catch (e) {
      toast.error(api.errText(e));
    }
  }, [toast]);

  const reloadJobs = useCallback(async () => {
    try {
      const rows = await api.listJobs({
        // ごみ箱では状態で絞らない。捨てたものを探すのに状態は手がかりにならない
        states:
          trashView || states.size === ALL_STATES.length ? undefined : [...states],
        templateIds: onlyThisTemplate && selectedTemplate ? [selectedTemplate] : undefined,
        search: search.trim() || undefined,
        trashed: trashView || undefined,
        sortBy,
        sortDesc,
        limit: 5000,
      });
      setJobs(rows);
      setTrashCount(await api.trashedJobCount());
    } catch (e) {
      toast.error(api.errText(e));
    }
  }, [
    states,
    trashView,
    search,
    sortBy,
    sortDesc,
    onlyThisTemplate,
    selectedTemplate,
    toast,
  ]);

  // フィルタ変更は入力のたびに走るので少し遅らせる
  const reloadRef = useRef(reloadJobs);
  reloadRef.current = reloadJobs;
  useEffect(() => {
    const t = window.setTimeout(() => void reloadRef.current(), 180);
    return () => window.clearTimeout(t);
  }, [states, trashView, search, sortBy, sortDesc, onlyThisTemplate, selectedTemplate]);

  useEffect(() => {
    void reloadTemplates();
    api
      .getSettings()
      .then((s) => {
        setSettings(s);
        if (s.ui.hideCompletedByDefault) {
          setStates(new Set<JobState>(["pending", "running", "unknown"]));
        }
      })
      .catch((e) => toast.error(api.errText(e)));
    api.queueStatus().then(setQueue).catch(() => {});
    api.connectionStatus().then(setConn).catch(() => {});
  }, [reloadTemplates, toast]);

  useEffect(() => {
    if (!selectedTemplate) {
      setTemplateDetail(null);
      return;
    }
    api.getTemplate(selectedTemplate).then(setTemplateDetail).catch(() => setTemplateDetail(null));
  }, [selectedTemplate, templates]);

  // --- イベント購読 --------------------------------------------------------

  useEffect(() => {
    const unlisteners: Promise<() => void>[] = [
      api.onJobUpdated((job) => {
        setJobs((prev) => {
          const i = prev.findIndex((j) => j.id === job.id);
          if (i < 0) return prev;
          const next = [...prev];
          next[i] = job;
          return next;
        });
        if (job.state !== "running") {
          setProgress((p) => {
            if (!(job.id in p)) return p;
            const next = { ...p };
            delete next[job.id];
            return next;
          });
        }
      }),
      api.onJobsInvalidated(() => void reloadRef.current()),
      api.onQueueChanged(setQueue),
      api.onProgress((p) => setProgress((prev) => ({ ...prev, [p.jobId]: p }))),
      api.onConnection(setConn),
      api.onLog((l) => {
        if (l.level === "error") toast.error(l.message);
        else if (l.level === "warn" && !l.jobId) toast.warn(l.message);
      }),
    ];
    return () => {
      for (const u of unlisteners) void u.then((f) => f());
    };
  }, [toast]);

  // --- 操作 ----------------------------------------------------------------

  const pinned: ParamDef[] = useMemo(
    () => (templateDetail?.parameters ?? []).filter((p) => p.pinned),
    [templateDetail],
  );

  const selectedIds = useMemo(() => [...selected], [selected]);

  const act = async (fn: () => Promise<unknown>, msg?: string) => {
    try {
      await fn();
      if (msg) toast.success(msg);
      await reloadRef.current();
    } catch (e) {
      toast.error(api.errText(e));
    }
  };

  const importTemplate = async () => {
    const picked = await open({
      multiple: false,
      filters: [{ name: "ComfyUI Export (API)", extensions: ["json"] }],
    });
    if (typeof picked !== "string") return;
    try {
      const draft = await api.importWorkflow(picked);
      setDialog({ kind: "editTemplate", draft });
    } catch (e) {
      toast.error(api.errText(e));
    }
  };

  const copyTemplate = async (id: string) => {
    try {
      const copy = await api.duplicateTemplate(id);
      await reloadTemplates();
      setSelectedTemplate(copy.id);
      toast.success(`「${copy.name}」を作成しました`);
    } catch (e) {
      toast.error(api.errText(e));
    }
  };

  // 削除は取り消せるので確認ダイアログを挟まない。
  // 毎回確認を出しても慣れて読まずに通してしまい、誤削除は防げないため。
  const removeTemplate = async (id: string, name: string) => {
    try {
      const trashPath = await api.deleteTemplate(id);
      if (selectedTemplate === id) setSelectedTemplate(null);
      await reloadTemplates();
      toast.undoable(`テンプレート「${name}」をごみ箱へ移しました`, async () => {
        try {
          const restored = await api.restoreTemplate(trashPath);
          await reloadTemplates();
          setSelectedTemplate(restored.id);
          toast.success("テンプレートを戻しました");
        } catch (e) {
          toast.error(api.errText(e));
        }
      });
    } catch (e) {
      toast.error(api.errText(e));
    }
  };

  const deleteSelected = async () => {
    if (selectedIds.length === 0) return;
    const ids = [...selectedIds];
    try {
      const n = await api.deleteJobs(ids);
      setSelected(new Set());
      await reloadRef.current();
      toast.undoable(`${n} 件のジョブをごみ箱へ移しました`, async () => {
        try {
          await api.restoreJobs(ids);
          await reloadRef.current();
          setSelected(new Set(ids));
          toast.success(`${ids.length} 件を戻しました`);
        } catch (e) {
          toast.error(api.errText(e));
        }
      });
    } catch (e) {
      toast.error(api.errText(e));
    }
  };

  const restoreSelected = async () => {
    await act(() => api.restoreJobs(selectedIds), `${selected.size} 件を戻しました`);
    setSelected(new Set());
  };

  // 物理削除だけは取り消せないので確認を出す
  const purgeSelected = async () => {
    if (selectedIds.length === 0) return;
    if (
      !window.confirm(
        `${selectedIds.length} 件を完全に削除します。\nこの操作は取り消せません。`,
      )
    )
      return;
    await act(() => api.purgeJobs(selectedIds), `${selectedIds.length} 件を完全に削除しました`);
    setSelected(new Set());
  };

  const emptyTrash = async () => {
    if (
      !window.confirm(
        `ごみ箱の ${trashCount} 件を完全に削除します。\nこの操作は取り消せません。`,
      )
    )
      return;
    await act(() => api.emptyJobTrash(), "ごみ箱を空にしました");
    setSelected(new Set());
  };

  const toggleState = (s: JobState) => {
    const next = new Set(states);
    next.has(s) ? next.delete(s) : next.add(s);
    setStates(next);
  };

  const sort = (col: string) => {
    if (col.startsWith("param:")) return; // パラメータ列は DB でソートできない
    if (sortBy === col) setSortDesc(!sortDesc);
    else {
      setSortBy(col);
      setSortDesc(true);
    }
  };

  const pendingCount = jobs.filter((j) => j.state === "pending").length;

  return (
    <div className="app">
      <div className="main">
        {/* --- テンプレート一覧 --- */}
        <div className="pane">
          <div className="pane-header">
            テンプレート
            <span className="spacer" />
            <button className="ghost" onClick={importTemplate} title="Export (API) の JSON を取り込む">
              ＋
            </button>
            <button className="ghost" onClick={() => void reloadTemplates()} title="再読み込み">
              ⟳
            </button>
          </div>
          <div className="pane-body">
            {templates.length === 0 && (
              <div className="empty-state">
                テンプレートがありません。
                <br />
                ＋ から ComfyUI の Export (API) JSON を取り込んでください。
              </div>
            )}
            {templates.map((t) => (
              <div
                key={t.id}
                className={`tpl-item ${selectedTemplate === t.id ? "selected" : ""}`}
                onClick={() => setSelectedTemplate(t.id)}
                onDoubleClick={() => setDialog({ kind: "editTemplate", templateId: t.id })}
              >
                <div className="name" title={t.description || t.name}>
                  {t.name}
                </div>
                <div className="meta">
                  ノード {t.nodeCount} / パラメータ {t.parameterCount}
                </div>
                {t.brokenPointers.length > 0 && (
                  <div className="broken" title={t.brokenPointers.join("\n")}>
                    ⚠ 解決できないポインタ {t.brokenPointers.length} 件
                  </div>
                )}
                {selectedTemplate === t.id && (
                  <div
                    style={{ display: "flex", gap: 3, marginTop: 5, flexWrap: "wrap" }}
                    onClick={(e) => e.stopPropagation()}
                  >
                    <button onClick={() => setDialog({ kind: "newJob", templateId: t.id })}>
                      ジョブを追加
                    </button>
                    <button onClick={() => setDialog({ kind: "batch", templateId: t.id })}>
                      バッチ生成
                    </button>
                    <button
                      className="ghost"
                      onClick={() => setDialog({ kind: "editTemplate", templateId: t.id })}
                    >
                      編集
                    </button>
                    <button className="ghost" onClick={() => copyTemplate(t.id)}>
                      複製
                    </button>
                    <button className="ghost danger" onClick={() => removeTemplate(t.id, t.name)}>
                      削除
                    </button>
                  </div>
                )}
              </div>
            ))}
          </div>
        </div>

        {/* --- ジョブ一覧 --- */}
        <div className="pane">
          <div className="filterbar">
            {!trashView &&
              ALL_STATES.map((s) => (
                <span
                  key={s}
                  className={`chip ${states.has(s) ? "on" : ""}`}
                  onClick={() => toggleState(s)}
                >
                  {STATE_LABELS[s]}
                </span>
              ))}
            {!trashView && (
              <span
                className={`chip ${onlyThisTemplate ? "on" : ""}`}
                onClick={() => setOnlyThisTemplate(!onlyThisTemplate)}
                title="選択中のテンプレートのジョブだけ表示"
              >
                テンプレートで絞込
              </span>
            )}
            <span
              className={`chip ${trashView ? "on" : ""}`}
              onClick={() => {
                setTrashView(!trashView);
                setSelected(new Set());
              }}
              title="削除したジョブは明示的に完全削除するまで残ります"
            >
              🗑 ごみ箱{trashCount > 0 ? ` (${trashCount})` : ""}
            </span>
            <input
              type="search"
              placeholder="名前・パラメータを検索"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
            <span className="spacer" />
            <span style={{ fontSize: 11.5, color: "var(--fg-faint)" }}>
              {jobs.length} 件表示 / {selected.size} 件選択
            </span>
            <button className="ghost" onClick={() => void reloadJobs()} title="再読み込み">
              ⟳
            </button>
          </div>

          <JobTable
            jobs={jobs}
            pinned={pinned}
            selected={selected}
            focusedId={focusedId}
            progress={progress}
            sortBy={sortBy}
            sortDesc={sortDesc}
            onSort={sort}
            onSelect={setSelected}
            onFocus={(id) => {
              setFocusedId(id);
              setDetailOpen(true);
            }}
            onActivate={(id) => {
              setFocusedId(id);
              setDetailOpen(true);
            }}
          />
        </div>

        {/* --- 詳細 --- */}
        {detailOpen && focusedId && (
          <JobDetail
            jobId={focusedId}
            onChanged={() => void reloadJobs()}
            onClose={() => setDetailOpen(false)}
          />
        )}
      </div>

      {/* --- 実行バー --- */}
      {trashView ? (
        <div className="runbar">
          <button
            className="primary"
            disabled={selected.size === 0}
            onClick={restoreSelected}
          >
            ↩ 選択を元に戻す ({selected.size})
          </button>
          <span className="spacer" />
          <button className="danger" disabled={selected.size === 0} onClick={purgeSelected}>
            選択を完全に削除
          </button>
          <button className="danger" disabled={trashCount === 0} onClick={emptyTrash}>
            ごみ箱を空にする ({trashCount})
          </button>
          <button onClick={() => setDialog({ kind: "settings" })}>設定</button>
        </div>
      ) : (
      <div className="runbar">
        <button
          className="primary"
          disabled={selected.size === 0}
          onClick={() => act(() => api.runJobs(selectedIds), `${selected.size} 件を実行キューに追加`)}
        >
          ▶ 選択したジョブを実行 ({selected.size})
        </button>
        <button
          disabled={pendingCount === 0}
          onClick={() => act(() => api.runPending(), "未実行のジョブを実行キューに追加")}
        >
          ▶ 未実行のジョブを実行 ({pendingCount})
        </button>

        <span style={{ width: 8 }} />

        <button disabled={!queue.running} onClick={() => act(() => api.stopRun(false))}>
          ⏸ 今のジョブを終えて停止
        </button>
        <button
          className="danger"
          disabled={!queue.running}
          onClick={() => act(() => api.stopRun(true))}
        >
          ⏹ 即座に停止
        </button>
        <button
          disabled={queue.active.length === 0}
          onClick={() => act(() => api.interruptCurrent(), "実行中のジョブを中断しました")}
          title="実行中の 1 件だけ中断し、連続実行は続けます"
        >
          このジョブを中断
        </button>

        <span className="spacer" />

        <button
          disabled={selected.size === 0}
          onClick={() =>
            setDialog({ kind: "repeat", jobs: jobs.filter((j) => selected.has(j.id)) })
          }
          title="N 件に複製。ランダムシードはコピーごとに抽選されます"
        >
          複製 / N 回…
        </button>
        <button disabled={selected.size === 0} onClick={() => act(() => api.resetJobs(selectedIds), "未実行に戻しました")}>
          未実行に戻す
        </button>
        <button
          className="danger"
          disabled={selected.size === 0}
          onClick={deleteSelected}
          title="ごみ箱へ移します。取り消せます"
        >
          削除
        </button>
        <button onClick={() => setDialog({ kind: "settings" })}>設定</button>
      </div>
      )}

      {/* --- ステータスバー --- */}
      <div className="statusbar">
        <span>
          <span className={`dot ${conn?.httpOk ? "ok" : "ng"}`} />
          ComfyUI {conn?.httpOk ? "接続中" : "未接続"}
          {conn?.apiPrefix ? ` (${conn.apiPrefix})` : ""}
        </span>
        <span>
          <span className={`dot ${conn?.wsOk ? "ok" : "idle"}`} />
          WebSocket {conn?.wsOk ? "接続中" : "切断"}
        </span>
        <span>
          実行キュー: {queue.queued.length} 件待ち / 実行中 {queue.active.length} 件
          {queue.stopping && "（停止中）"}
        </span>
        {conn?.message && <span style={{ color: "var(--err)" }}>{conn.message}</span>}
        <span className="spacer" />
        {settings && <span>{settings.comfyui.baseUrl}</span>}
        <button
          className="ghost"
          style={{ padding: "0 6px" }}
          onClick={() => act(() => api.testConnection(), "接続を確認しました")}
        >
          再接続
        </button>
        <button
          className="ghost"
          style={{ padding: "0 6px" }}
          onClick={() => act(() => api.recheckRunning(), "実行中ジョブの状態を再確認しました")}
          title="要確認のジョブを ComfyUI に問い合わせ直します"
        >
          状態を再確認
        </button>
      </div>

      {/* --- ダイアログ --- */}
      {dialog?.kind === "settings" && (
        <SettingsDialog onClose={() => setDialog(null)} onSaved={setSettings} />
      )}
      {dialog?.kind === "newJob" && (
        <NewJobDialog
          templateId={dialog.templateId}
          onClose={() => setDialog(null)}
          onCreated={() => void reloadJobs()}
        />
      )}
      {dialog?.kind === "batch" && (
        <BatchDialog
          templateId={dialog.templateId}
          onClose={() => setDialog(null)}
          onCreated={() => void reloadJobs()}
        />
      )}
      {dialog?.kind === "repeat" && (
        <RepeatDialog
          jobs={dialog.jobs}
          onClose={() => setDialog(null)}
          onCreated={() => void reloadJobs()}
        />
      )}
      {dialog?.kind === "editTemplate" && (
        <TemplateEditor
          templateId={dialog.templateId}
          draft={dialog.draft}
          onClose={() => setDialog(null)}
          onSaved={() => void reloadTemplates()}
        />
      )}
    </div>
  );
}
