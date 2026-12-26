import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open, save } from "@tauri-apps/plugin-dialog";
import * as api from "./api";
import { registerDropTarget } from "./dragdrop";
import { STATE_LABELS } from "./format";
import BatchDialog from "./components/BatchDialog";
import ComfyLog from "./components/ComfyLog";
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
  ProcessStatus,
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

/** ComfyUI の起動・停止。起動コマンドが未設定なら何も出さない。 */
function ProcessControl({ proc, connected }: { proc: ProcessStatus; connected: boolean }) {
  const toast = useToast();
  const managed = proc.state === "starting" || proc.state === "running";
  if (!proc.configured && !managed) return null;

  const run = (fn: () => Promise<void>) => fn().catch((e) => toast.error(api.errText(e)));
  const label = {
    unmanaged: null,
    starting: "起動中…",
    running: null,
    exited: "終了しました",
    failed: "起動できません",
  }[proc.state];

  return (
    <span title={proc.message ?? undefined}>
      {label && (
        <span style={proc.state === "failed" ? { color: "var(--err)" } : undefined}>{label} </span>
      )}
      {managed ? (
        <button
          className="ghost"
          style={{ padding: "0 6px" }}
          onClick={() => {
            if (window.confirm("ComfyUI を停止します。\nブラウザから実行中の処理も止まります。"))
              void run(api.comfyStop);
          }}
        >
          ComfyUI を停止
        </button>
      ) : (
        !connected && (
          <button
            className="ghost"
            style={{ padding: "0 6px" }}
            onClick={() => void run(api.comfyStart)}
          >
            ComfyUI を起動
          </button>
        )
      )}
      {proc.state !== "unmanaged" && (
        <button
          className="ghost"
          style={{ padding: "0 6px" }}
          onClick={() => void run(() => api.openPath(proc.logPath))}
        >
          ログ
        </button>
      )}
    </span>
  );
}

const ALL_STATES: JobState[] = ["pending", "running", "completed", "unknown"];

const JSON_FILTER = [{ name: "JSON", extensions: ["json"] }];

/** 保存ダイアログに出す既定のファイル名。使えない文字を落とす。 */
function safeFileName(s: string): string {
  return s.replace(/[\\/:*?"<>|]/g, "_").trim() || "export";
}

/** 書き出しファイル名に入れる時刻。`YYYYmmdd-HHMMSS` */
function fileStamp(d = new Date()): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return (
    `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}` +
    `-${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}`
  );
}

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
  const [proc, setProc] = useState<ProcessStatus | null>(null);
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
    api.comfyProcessStatus().then(setProc).catch(() => {});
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
      api.onProcess(setProc),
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

  // --- 書き出しと取り込み (SPEC §11) ---------------------------------------

  /**
   * JSON を取り込む。種別はコア側が中身から判定するので、
   * 呼び出し側（ボタン／Drag & Drop）はどれが来るかを気にしなくてよい。
   */
  const importPaths = useCallback(
    async (paths: string[]) => {
      const files = paths.filter((p) => p.toLowerCase().endsWith(".json"));
      if (files.length === 0) {
        toast.error("取り込めるのは JSON ファイルだけです");
        return;
      }

      // 基本ソースは、パラメータを切り出すまでテンプレートとして使えない。
      // 1 つだけ渡されたならそのまま編集画面へ送る。複数のときは編集画面を
      // 出しようがないので、パラメータなしのテンプレートとして入れるに留める。
      if (files.length === 1) {
        try {
          const info = await api.inspectImport(files[0]);
          if (info.kind === "source") {
            setDialog({
              kind: "editTemplate",
              draft: await api.importWorkflow(files[0]),
            });
            return;
          }
        } catch (e) {
          toast.error(api.errText(e));
          return;
        }
      }

      let added = 0;
      let skipped = 0;
      let jobs = 0;
      let lastTemplateId: string | null = null;
      const errors: string[] = [];

      for (const file of files) {
        try {
          const r = await api.importFile(file);
          added += r.templatesAdded;
          skipped += r.templatesSkipped;
          jobs += r.jobsAdded;
          if (r.templateIds.length > 0) {
            lastTemplateId = r.templateIds[r.templateIds.length - 1];
          }
        } catch (e) {
          errors.push(`${file.split(/[\\/]/).pop()}: ${api.errText(e)}`);
        }
      }

      await reloadTemplates();
      await reloadRef.current();
      if (lastTemplateId) setSelectedTemplate(lastTemplateId);

      const done = [
        added > 0 ? `テンプレート ${added} 件` : "",
        jobs > 0 ? `ジョブ ${jobs} 件` : "",
      ].filter(Boolean);
      if (done.length > 0) {
        const note = skipped > 0 ? `（同じもの ${skipped} 件は飛ばしました）` : "";
        toast.success(`${done.join(" / ")}を取り込みました${note}`);
      } else if (errors.length === 0) {
        toast.warn(`既に同じものがあるため取り込みませんでした（${skipped} 件）`);
      }
      for (const msg of errors) toast.error(msg);
    },
    [reloadTemplates, toast],
  );

  const importViaDialog = async () => {
    const picked = await open({ multiple: true, filters: JSON_FILTER });
    const paths = Array.isArray(picked) ? picked : typeof picked === "string" ? [picked] : [];
    if (paths.length > 0) await importPaths(paths);
  };

  // ウィンドウへのドロップを取り込みに回す。
  // パラメータ欄のドロップ (SPEC §5.3) は各欄が自分で受けるのでここには来ない。
  // ダイアログは .main の外にあるため、表示中のドロップでは取り込みが走らない。
  const mainRef = useRef<HTMLDivElement>(null);
  const importRef = useRef(importPaths);
  importRef.current = importPaths;
  useEffect(() => {
    const el = mainRef.current;
    if (!el) return;
    return registerDropTarget(el, (paths) => void importRef.current(paths));
  }, []);

  const exportTemplate = async (t: TemplateSummary) => {
    const path = await save({
      defaultPath: `${safeFileName(t.name)}.jobtemplate.json`,
      filters: JSON_FILTER,
    });
    if (!path) return;
    try {
      await api.exportTemplates([t.id], path);
      toast.success(`「${t.name}」を書き出しました`);
    } catch (e) {
      toast.error(api.errText(e));
    }
  };

  const exportSelectedJobs = async () => {
    if (selectedIds.length === 0) return;
    const path = await save({
      defaultPath: `jobs-${fileStamp()}.jobs.json`,
      filters: JSON_FILTER,
    });
    if (!path) return;
    try {
      const n = await api.exportJobs(selectedIds, path);
      toast.success(`${n} 件のジョブを書き出しました`);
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
      <div className="main" ref={mainRef}>
        {/* --- テンプレート一覧 --- */}
        <div className="pane">
          <div className="pane-header">
            テンプレート
            <span className="spacer" />
            <button
              className="ghost"
              onClick={() => void importViaDialog()}
              title="JSON を取り込む（Export (API) / ジョブテンプレート / 書き出しファイル）"
            >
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
                <br />
                JSON をこのウィンドウに落としても取り込めます。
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
                    <button
                      className="ghost"
                      onClick={() => void exportTemplate(t)}
                      title="JSON に書き出す。そのまま取り込み直せます"
                    >
                      書き出し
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

        {settings && (
          <label
            className="row"
            title="リトライしても成功しなかったときの動作です。停止した場合、残りのジョブは未実行のまま残ります。実行中でも変更できます"
          >
            <span>失敗時:</span>
            <select
              value={settings.execution.stopOnFailure ? "stop" : "skip"}
              onChange={(e) => {
                const stop = e.target.value === "stop";
                void act(async () => setSettings(await api.setStopOnFailure(stop)));
              }}
            >
              <option value="stop">全体を停止</option>
              <option value="skip">スキップして続行</option>
            </select>
          </label>
        )}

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

        <span style={{ width: 8 }} />

        <button
          disabled={selected.size === 0}
          onClick={() => void exportSelectedJobs()}
          title="選択したジョブを JSON に書き出します（作成時点のテンプレートも含む）"
        >
          書き出し
        </button>
        <button
          onClick={() => void importViaDialog()}
          title="JSON を取り込む（Export (API) / ジョブテンプレート / 書き出しファイル）"
        >
          取り込み
        </button>
        <button onClick={() => setDialog({ kind: "settings" })}>設定</button>
      </div>
      )}

      <ComfyLog />

      {/* --- ステータスバー --- */}
      <div className="statusbar">
        <span>
          <span className={`dot ${conn?.httpOk ? "ok" : "ng"}`} />
          ComfyUI {conn?.httpOk ? "接続中" : "未接続"}
          {conn?.apiPrefix ? ` (${conn.apiPrefix})` : ""}
        </span>
        {proc && <ProcessControl proc={proc} connected={!!conn?.httpOk} />}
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
