import { useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import * as api from "../api";
import Modal from "./Modal";
import ParamForm from "./ParamForm";
import { useToast } from "./Toasts";
import { valueToDisplay } from "../format";
import type {
  AxisSource,
  BatchAxis,
  BatchPreview,
  JobTemplate,
  ParamDef,
  ParamValues,
} from "../types";

interface Props {
  templateId: string;
  onClose: () => void;
  onCreated: () => void;
}

export default function BatchDialog({ templateId, onClose, onCreated }: Props) {
  const toast = useToast();
  const [tpl, setTpl] = useState<JobTemplate | null>(null);
  const [baseValues, setBaseValues] = useState<ParamValues>({});
  const [axes, setAxes] = useState<BatchAxis[]>([]);
  const [namePattern, setNamePattern] = useState("{template} {suffix}");
  const [preview, setPreview] = useState<BatchPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api
      .getTemplate(templateId)
      .then((t) => {
        setTpl(t);
        const init: ParamValues = {};
        for (const p of t.parameters) {
          if (p.default !== undefined && p.default !== null) init[p.id] = p.default;
        }
        setBaseValues(init);
        setNamePattern(`${t.name} {suffix}`);
      })
      .catch((e) => toast.error(api.errText(e)));
  }, [templateId, toast]);

  const refresh = useCallback(async () => {
    if (!tpl) return;
    try {
      const p = await api.batchPreview({
        templateId: tpl.id,
        baseValues,
        axes,
        namePattern,
      });
      setPreview(p);
      setError(null);
    } catch (e) {
      setPreview(null);
      setError(api.errText(e));
    }
  }, [tpl, baseValues, axes, namePattern]);

  useEffect(() => {
    const t = window.setTimeout(() => void refresh(), 250);
    return () => window.clearTimeout(t);
  }, [refresh]);

  if (!tpl) {
    return (
      <Modal title="バッチ生成" width={900} onClose={onClose}>
        <div className="empty-state">読み込み中…</div>
      </Modal>
    );
  }

  const axisParamIds = axes.map((a) => a.parameterId);
  const available = tpl.parameters.filter((p) => !axisParamIds.includes(p.id));

  const addAxis = (param: ParamDef) => {
    setAxes([...axes, { parameterId: param.id, source: defaultSource(param) }]);
  };

  const create = async () => {
    if (!preview) return;
    if (preview.exceedsLimit) {
      const ok = window.confirm(
        `${preview.total} 件のジョブを作成します（警告しきい値 ${preview.limit} 件）。続行しますか？`,
      );
      if (!ok) return;
    }
    setBusy(true);
    try {
      const n = await api.batchCreate({
        templateId: tpl.id,
        baseValues,
        axes,
        namePattern,
      });
      toast.success(`${n} 件のジョブを作成しました`);
      onCreated();
      onClose();
    } catch (e) {
      toast.error(api.errText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      title="バッチ生成"
      width={980}
      onClose={onClose}
      footer={
        <>
          <button className="primary" onClick={create} disabled={busy || !preview || preview.total === 0}>
            {preview ? `${preview.total} 件を作成` : "作成"}
          </button>
          <button onClick={onClose}>キャンセル</button>
          {preview?.exceedsLimit && (
            <span style={{ alignSelf: "center", color: "var(--warn)", fontSize: 11.5 }}>
              ⚠ 警告しきい値 {preview.limit} 件を超えています
            </span>
          )}
        </>
      }
    >
      <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 12 }}>
        {/* --- 左: 固定値と軸 --- */}
        <div>
          <h4 style={{ margin: "0 0 6px", fontSize: 12, color: "var(--fg-dim)" }}>
            生成軸（直積で展開されます）
          </h4>

          {axes.length === 0 && (
            <div className="hint" style={{ marginBottom: 8 }}>
              軸を追加しない場合は 1 件だけ作成されます。
            </div>
          )}

          {axes.map((axis, i) => {
            const param = tpl.parameters.find((p) => p.id === axis.parameterId);
            return (
              <AxisEditor
                key={`${axis.parameterId}-${i}`}
                label={param?.label ?? axis.parameterId}
                source={axis.source}
                onChange={(source) =>
                  setAxes(axes.map((a, k) => (k === i ? { ...a, source } : a)))
                }
                onRemove={() => setAxes(axes.filter((_, k) => k !== i))}
                count={preview?.axes[i]?.count}
                samples={preview?.axes[i]?.samples}
              />
            );
          })}

          {available.length > 0 && (
            <div className="row" style={{ marginTop: 8 }}>
              <select
                value=""
                onChange={(e) => {
                  const p = available.find((x) => x.id === e.target.value);
                  if (p) addAxis(p);
                }}
                style={{ flex: 1 }}
              >
                <option value="">＋ 軸として使うパラメータを選択…</option>
                {available.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.label}
                  </option>
                ))}
              </select>
            </div>
          )}

          <div className="field" style={{ marginTop: 14 }}>
            <label>ジョブ名の規則</label>
            <input
              type="text"
              className="mono"
              value={namePattern}
              onChange={(e) => setNamePattern(e.target.value)}
            />
            <div className="hint">
              {"{template} {suffix} {index} {index:04d} {date} {パラメータID} {パラメータID.stem}"}
              <br />
              {"{suffix} はパスのファイル名です。パスが無ければ #0001 形式の連番になります"}
            </div>
          </div>

          <h4 style={{ margin: "14px 0 6px", fontSize: 12, color: "var(--fg-dim)" }}>
            固定値
          </h4>
          <ParamForm
            template={tpl}
            values={baseValues}
            onChange={setBaseValues}
            hiddenIds={axisParamIds}
          />
        </div>

        {/* --- 右: プレビュー --- */}
        <div>
          <h4 style={{ margin: "0 0 6px", fontSize: 12, color: "var(--fg-dim)" }}>
            プレビュー
          </h4>
          {error && <div className="err-text">{error}</div>}
          {preview && (
            <>
              <div style={{ marginBottom: 8 }}>
                生成件数: <b>{preview.total}</b> 件
                {preview.axes.length > 0 && (
                  <span style={{ color: "var(--fg-faint)" }}>
                    {" "}
                    （{preview.axes.map((a) => a.count).join(" × ")}）
                  </span>
                )}
              </div>
              <div style={{ maxHeight: 420, overflow: "auto" }}>
                <table className="jobs">
                  <thead>
                    <tr>
                      <th style={{ width: 40 }} className="num">
                        #
                      </th>
                      <th>ジョブ名</th>
                    </tr>
                  </thead>
                  <tbody>
                    {preview.rows.map((r) => (
                      <tr key={r.index}>
                        <td className="num">{r.index}</td>
                        <td title={r.name}>{r.name}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                {preview.total > preview.rows.length && (
                  <div className="hint" style={{ padding: 6 }}>
                    ほか {preview.total - preview.rows.length} 件
                  </div>
                )}
              </div>
            </>
          )}
        </div>
      </div>
    </Modal>
  );
}

function AxisEditor({
  label,
  source,
  onChange,
  onRemove,
  count,
  samples,
}: {
  label: string;
  source: AxisSource;
  onChange: (s: AxisSource) => void;
  onRemove: () => void;
  count?: number;
  samples?: unknown[];
}) {
  const toast = useToast();

  const pickFolder = async () => {
    const dir = await open({ directory: true, multiple: false });
    if (typeof dir === "string" && source.kind === "folderScan") {
      onChange({ ...source, dir });
    }
  };

  return (
    <div
      style={{
        border: "1px solid var(--border)",
        borderRadius: 5,
        padding: 8,
        marginBottom: 8,
        background: "var(--bg-2)",
      }}
    >
      <div className="row" style={{ marginBottom: 6 }}>
        <b style={{ flex: 1 }}>{label}</b>
        {count !== undefined && (
          <span style={{ fontSize: 11.5, color: "var(--fg-faint)" }}>{count} 値</span>
        )}
        <button className="ghost danger" onClick={onRemove}>
          ✕
        </button>
      </div>

      <select
        value={source.kind}
        onChange={(e) => onChange(emptySource(e.target.value as AxisSource["kind"]))}
        style={{ width: "100%", marginBottom: 6 }}
      >
        <option value="list">手入力リスト</option>
        <option value="numberRange">数値範囲</option>
        <option value="folderScan">フォルダ走査</option>
        <option value="randomSeed">乱数シード</option>
        <option value="sequentialSeed">連番シード</option>
      </select>

      {source.kind === "list" && (
        <textarea
          rows={4}
          style={{ width: "100%" }}
          placeholder="1 行に 1 値"
          value={source.values.map((v) => valueToDisplay(v)).join("\n")}
          onChange={(e) =>
            onChange({
              kind: "list",
              values: e.target.value.split("\n").map((s) => s.trim()).filter(Boolean),
            })
          }
        />
      )}

      {source.kind === "numberRange" && (
        <div className="row">
          <Num label="開始" v={source.start} on={(start) => onChange({ ...source, start })} />
          <Num label="終了" v={source.end} on={(end) => onChange({ ...source, end })} />
          <Num label="刻み" v={source.step} on={(step) => onChange({ ...source, step })} />
        </div>
      )}

      {source.kind === "folderScan" && (
        <>
          <div className="row" style={{ marginBottom: 6 }}>
            <input
              type="text"
              className="mono"
              style={{ flex: 1 }}
              placeholder="フォルダを選択"
              value={source.dir}
              onChange={(e) => onChange({ ...source, dir: e.target.value })}
            />
            <button className="ghost" onClick={pickFolder}>
              📁
            </button>
          </div>
          <div className="row">
            <input
              type="text"
              className="mono"
              style={{ flex: 1 }}
              placeholder="*.mp4"
              value={source.pattern ?? ""}
              onChange={(e) => onChange({ ...source, pattern: e.target.value })}
            />
            <label className="row" style={{ cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={source.recursive}
                onChange={(e) => onChange({ ...source, recursive: e.target.checked })}
              />
              <span style={{ fontSize: 11.5 }}>再帰</span>
            </label>
            <button
              className="ghost"
              title="ヒット件数を確認"
              onClick={async () => {
                try {
                  const files = await api.scanFolder(
                    source.dir,
                    source.pattern,
                    source.recursive,
                  );
                  toast.info(`${files.length} 件のファイルが見つかりました`);
                } catch (e) {
                  toast.error(api.errText(e));
                }
              }}
            >
              確認
            </button>
          </div>
        </>
      )}

      {source.kind === "randomSeed" && (
        <div className="row">
          <Num label="個数" v={source.count} on={(count) => onChange({ ...source, count })} />
          <Num label="最小" v={source.min ?? 0} on={(min) => onChange({ ...source, min })} />
          <Num
            label="最大"
            v={source.max ?? 9007199254740991}
            on={(max) => onChange({ ...source, max })}
          />
        </div>
      )}

      {source.kind === "sequentialSeed" && (
        <div className="row">
          <Num label="基準値" v={source.base} on={(base) => onChange({ ...source, base })} />
          <Num label="個数" v={source.count} on={(count) => onChange({ ...source, count })} />
          <Num label="刻み" v={source.step ?? 1} on={(step) => onChange({ ...source, step })} />
        </div>
      )}

      {samples && samples.length > 0 && (
        <div className="hint mono" style={{ marginTop: 5 }}>
          {samples.map((s) => valueToDisplay(s)).join(", ")}
          {count !== undefined && count > samples.length ? " …" : ""}
        </div>
      )}
    </div>
  );
}

function Num({
  label,
  v,
  on,
}: {
  label: string;
  v: number;
  on: (n: number) => void;
}) {
  return (
    <div className="field" style={{ flex: 1, marginBottom: 0 }}>
      <label>{label}</label>
      <input type="number" value={v} onChange={(e) => on(Number(e.target.value) || 0)} />
    </div>
  );
}

function defaultSource(param: ParamDef): AxisSource {
  switch (param.type) {
    case "seed":
      return { kind: "randomSeed", count: 4 };
    case "int":
      return { kind: "numberRange", start: 1, end: 10, step: 1 };
    case "float":
      return { kind: "numberRange", start: 0, end: 1, step: 0.1 };
    case "filePath":
    case "comfyInputFile":
      return { kind: "folderScan", dir: "", pattern: "*.*", recursive: false };
    default:
      return { kind: "list", values: [] };
  }
}

function emptySource(kind: AxisSource["kind"]): AxisSource {
  switch (kind) {
    case "numberRange":
      return { kind, start: 0, end: 10, step: 1 };
    case "folderScan":
      return { kind, dir: "", pattern: "*.*", recursive: false };
    case "randomSeed":
      return { kind, count: 4 };
    case "sequentialSeed":
      return { kind, base: 0, count: 4, step: 1 };
    default:
      return { kind: "list", values: [] };
  }
}
