import { useEffect, useMemo, useState } from "react";
import * as api from "../api";
import Modal from "./Modal";
import { useToast } from "./Toasts";
import { ParamInput } from "./ParamField";
import { valueToDisplay } from "../format";
import type {
  InputSpec,
  JobTemplate,
  ParamDef,
  ParamOptions,
  ParamType,
  ParamSuggestion,
} from "../types";

interface Props {
  /** 既存テンプレートの ID。新規作成時は取り込み済みの下書きを `draft` で渡す。 */
  templateId?: string;
  draft?: JobTemplate;
  onClose: () => void;
  onSaved: () => void;
}

const TYPE_LABELS: Record<ParamType, string> = {
  string: "文字列",
  text: "複数行テキスト",
  int: "整数",
  float: "小数",
  bool: "真偽値",
  enum: "選択肢",
  seed: "シード",
  color: "色",
  filePath: "ファイルパス（絶対パス）",
  dirPath: "フォルダパス",
  comfyInputFile: "ComfyUI 入力ファイル（アップロード）",
};

export default function TemplateEditor({ templateId, draft, onClose, onSaved }: Props) {
  const toast = useToast();
  const [tpl, setTpl] = useState<JobTemplate | null>(draft ?? null);
  const [suggestions, setSuggestions] = useState<ParamSuggestion[]>([]);
  const [filter, setFilter] = useState("");
  const [selectedParam, setSelectedParam] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  /** JSON Pointer → ComfyUI が申告する入力仕様 (SPEC §5.5) */
  const [specs, setSpecs] = useState<Record<string, InputSpec>>({});
  const [specState, setSpecState] = useState<"idle" | "loading" | "done" | "offline">(
    "idle",
  );

  useEffect(() => {
    if (draft || !templateId) return;
    api
      .getTemplate(templateId)
      .then(setTpl)
      .catch((e) => toast.error(api.errText(e)));
  }, [templateId, draft, toast]);

  // 候補はテンプレートの source から直接算出する（保存前でも使えるように）
  useEffect(() => {
    if (!tpl) return;
    setSuggestions(localSuggest(tpl));
  }, [tpl]);

  // 入力仕様は ComfyUI から取る。未接続でも編集は続けられるよう失敗は無視する。
  const source = tpl?.source;
  useEffect(() => {
    if (!source) return;
    let cancelled = false;
    setSpecState("loading");
    api
      .fetchInputSpecs(source)
      .then((list) => {
        if (cancelled) return;
        setSpecs(Object.fromEntries(list.map((s) => [s.pointer, s])));
        setSpecState(list.length > 0 ? "done" : "offline");
      })
      .catch(() => {
        if (!cancelled) setSpecState("offline");
      });
    return () => {
      cancelled = true;
    };
  }, [source]);

  const used = useMemo(
    () => new Set(tpl?.parameters.map((p) => p.pointer) ?? []),
    [tpl],
  );

  const shown = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return suggestions.filter((s) => {
      if (used.has(s.pointer)) return false;
      if (!q) return true;
      return (
        s.pointer.toLowerCase().includes(q) ||
        s.classType.toLowerCase().includes(q) ||
        s.inputName.toLowerCase().includes(q) ||
        (s.nodeTitle ?? "").toLowerCase().includes(q)
      );
    });
  }, [suggestions, used, filter]);

  if (!tpl) {
    return (
      <Modal title="テンプレート編集" width={960} onClose={onClose}>
        <div className="empty-state">読み込み中…</div>
      </Modal>
    );
  }

  const patch = (p: Partial<JobTemplate>) => setTpl({ ...tpl, ...p });

  const addParam = (s: ParamSuggestion) => {
    const id = nextParamId(tpl.parameters);
    const base: ParamDef = {
      id,
      pointer: s.pointer,
      label: s.nodeTitle ? `${s.nodeTitle} / ${s.inputName}` : `${s.classType} / ${s.inputName}`,
      type: s.suggestedType,
      required: true,
      default: s.suggestedType === "seed" ? { mode: "random" } : s.currentValue,
      order: tpl.parameters.length,
      pinned: tpl.parameters.length < 2,
      options: defaultOptions(s.suggestedType),
    };
    // ComfyUI が選択肢や範囲を申告していればそちらを優先する
    const def = applySpec(base, specs[s.pointer]);
    patch({ parameters: [...tpl.parameters, def] });
    setSelectedParam(id);
  };

  /** 全パラメータに最新の入力仕様を当て直す。モデルを追加したあとなどに使う。 */
  const refreshSpecs = async () => {
    setSpecState("loading");
    try {
      const list = await api.fetchInputSpecs(tpl.source);
      const map = Object.fromEntries(list.map((s) => [s.pointer, s]));
      setSpecs(map);
      setSpecState(list.length > 0 ? "done" : "offline");
      if (list.length === 0) {
        toast.warn("ComfyUI から入力仕様を取得できませんでした。接続を確認してください。");
        return;
      }
      const updated = tpl.parameters.map((p) => applySpec(p, map[p.pointer]));
      patch({ parameters: updated });
      const n = updated.filter((p) => p.options?.choices?.length).length;
      toast.success(`入力仕様を更新しました（選択肢つき ${n} 件）`);
    } catch (e) {
      setSpecState("offline");
      toast.error(api.errText(e));
    }
  };

  const updateParam = (id: string, p: Partial<ParamDef>) =>
    patch({
      parameters: tpl.parameters.map((x) => (x.id === id ? { ...x, ...p } : x)),
    });

  const removeParam = (id: string) => {
    const removed = tpl.parameters.find((x) => x.id === id);
    // 並び順ごと戻せるよう、配列を丸ごと控えておく
    const before = tpl.parameters;
    patch({ parameters: tpl.parameters.filter((x) => x.id !== id) });
    if (selectedParam === id) setSelectedParam(null);
    toast.undoable(`パラメータ「${removed?.label ?? id}」を削除しました`, () => {
      setTpl((cur) => (cur ? { ...cur, parameters: before } : cur));
      setSelectedParam(id);
    });
  };

  const moveParam = (id: string, delta: number) => {
    const list = [...tpl.parameters].sort((a, b) => a.order - b.order);
    const i = list.findIndex((x) => x.id === id);
    const j = i + delta;
    if (i < 0 || j < 0 || j >= list.length) return;
    [list[i], list[j]] = [list[j], list[i]];
    patch({ parameters: list.map((x, k) => ({ ...x, order: k })) });
  };

  const save = async () => {
    setSaving(true);
    try {
      await api.saveTemplate(tpl);
      toast.success("テンプレートを保存しました");
      onSaved();
      onClose();
    } catch (e) {
      toast.error(api.errText(e));
    } finally {
      setSaving(false);
    }
  };

  const current = tpl.parameters.find((p) => p.id === selectedParam) ?? null;
  const sorted = [...tpl.parameters].sort((a, b) => a.order - b.order);

  return (
    <Modal
      title={templateId ? "テンプレートを編集" : "テンプレートを作成"}
      width={1020}
      onClose={onClose}
      footer={
        <>
          <button className="primary" onClick={save} disabled={saving}>
            保存
          </button>
          <button onClick={onClose}>キャンセル</button>
          <button
            onClick={refreshSpecs}
            disabled={specState === "loading"}
            title="ComfyUI からモデル名やサンプラー名の一覧を取り直し、全パラメータに反映します"
          >
            {specState === "loading" ? "取得中…" : "選択肢を ComfyUI から更新"}
          </button>
          <span className="spacer" />
          <span style={{ fontSize: 11.5, color: "var(--fg-faint)", alignSelf: "center" }}>
            ノード {Object.keys(tpl.source ?? {}).length} / パラメータ {tpl.parameters.length}
            {specState === "offline" && " ・ ComfyUI 未接続（選択肢は取得できません）"}
          </span>
        </>
      }
    >
      <div style={{ display: "flex", gap: 10, marginBottom: 12 }}>
        <div className="field" style={{ flex: 1, marginBottom: 0 }}>
          <label>テンプレート名</label>
          <input
            type="text"
            value={tpl.name}
            onChange={(e) => patch({ name: e.target.value })}
          />
        </div>
        <div className="field" style={{ flex: 2, marginBottom: 0 }}>
          <label>説明</label>
          <input
            type="text"
            value={tpl.description ?? ""}
            onChange={(e) => patch({ description: e.target.value })}
          />
        </div>
        <div className="field" style={{ width: 110, marginBottom: 0 }}>
          <label>既定リトライ</label>
          <input
            type="number"
            min={0}
            value={tpl.defaults.maxRetry ?? ""}
            placeholder="全体設定"
            onChange={(e) =>
              patch({
                defaults: {
                  maxRetry: e.target.value === "" ? undefined : Number(e.target.value),
                },
              })
            }
          />
        </div>
      </div>

      <div style={{ display: "grid", gridTemplateColumns: "300px 1fr 300px", gap: 10, minHeight: 380 }}>
        {/* --- 候補 --- */}
        <Panel title="パラメータ化できる入力">
          <input
            type="search"
            placeholder="ノード名・入力名で絞り込み"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            style={{ width: "100%", marginBottom: 6 }}
          />
          <div style={{ maxHeight: 340, overflow: "auto" }}>
            {shown.length === 0 && (
              <div className="hint">追加できる入力がありません。</div>
            )}
            {shown.map((s) => {
              const choices = specs[s.pointer]?.choices;
              return (
                <div
                  key={s.pointer}
                  className="tpl-item"
                  onClick={() => addParam(s)}
                  title={specs[s.pointer]?.tooltip ?? s.pointer}
                >
                  <div className="name">
                    {s.nodeTitle ?? s.classType} / {s.inputName}
                  </div>
                  <div className="meta mono">
                    {s.pointer} = {truncate(valueToDisplay(s.currentValue), 28)}
                  </div>
                  {choices && choices.length > 0 && (
                    <div className="meta" style={{ color: "var(--accent)" }}>
                      ▼ 選択肢 {choices.length} 件
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </Panel>

        {/* --- 追加済み --- */}
        <Panel title={`パラメータ (${sorted.length})`}>
          {sorted.length === 0 && (
            <div className="hint">
              左の一覧から、ジョブごとに差し替えたい入力をクリックして追加してください。
            </div>
          )}
          <div style={{ maxHeight: 370, overflow: "auto" }}>
            {sorted.map((p, i) => {
              const broken = !pointerExists(tpl.source, p.pointer);
              return (
                <div
                  key={p.id}
                  className={`tpl-item ${selectedParam === p.id ? "selected" : ""}`}
                  onClick={() => setSelectedParam(p.id)}
                >
                  <div className="name">
                    {p.pinned && "📌 "}
                    {p.label}
                    {p.required && <span className="req"> *</span>}
                  </div>
                  <div className="meta mono">
                    {TYPE_LABELS[p.type]} · {p.pointer}
                  </div>
                  {broken && (
                    <div className="broken">⚠ この JSON Pointer は基本ソースに存在しません</div>
                  )}
                  <div style={{ display: "flex", gap: 3, marginTop: 3 }} onClick={(e) => e.stopPropagation()}>
                    <button className="ghost" disabled={i === 0} onClick={() => moveParam(p.id, -1)}>
                      ↑
                    </button>
                    <button
                      className="ghost"
                      disabled={i === sorted.length - 1}
                      onClick={() => moveParam(p.id, 1)}
                    >
                      ↓
                    </button>
                    <button className="ghost danger" onClick={() => removeParam(p.id)}>
                      削除
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        </Panel>

        {/* --- 詳細 --- */}
        <Panel title="パラメータ設定">
          {!current ? (
            <div className="hint">パラメータを選択すると設定できます。</div>
          ) : (
            <ParamSettings
              def={current}
              spec={specs[current.pointer]}
              onChange={(p) => updateParam(current.id, p)}
            />
          )}
        </Panel>
      </div>
    </Modal>
  );
}

function ParamSettings({
  def,
  spec,
  onChange,
}: {
  def: ParamDef;
  spec?: InputSpec;
  onChange: (p: Partial<ParamDef>) => void;
}) {
  const o = def.options ?? {};
  const setOpt = (p: Partial<typeof o>) => onChange({ options: { ...o, ...p } });
  const numeric = def.type === "int" || def.type === "float" || def.type === "seed";
  const pathy =
    def.type === "filePath" || def.type === "dirPath" || def.type === "comfyInputFile";

  return (
    <div style={{ maxHeight: 370, overflow: "auto", paddingRight: 4 }}>
      <div className="field">
        <label>表示名</label>
        <input type="text" value={def.label} onChange={(e) => onChange({ label: e.target.value })} />
      </div>

      <div className="field">
        <label>JSON Pointer</label>
        <input
          type="text"
          className="mono"
          value={def.pointer}
          onChange={(e) => onChange({ pointer: e.target.value })}
        />
      </div>

      <div className="field">
        <label>型</label>
        <select value={def.type} onChange={(e) => onChange({ type: e.target.value as ParamType })}>
          {Object.entries(TYPE_LABELS).map(([k, v]) => (
            <option key={k} value={k}>
              {v}
            </option>
          ))}
        </select>
        {spec?.choices && spec.choices.length > 0 && def.type !== "enum" && (
          <div className="hint">
            ComfyUI はこの入力に {spec.choices.length} 件の選択肢を申告しています。
            <button
              className="ghost"
              style={{ padding: "0 6px", marginLeft: 4 }}
              onClick={() =>
                onChange({ type: "enum", options: { ...o, choices: spec.choices } })
              }
            >
              選択肢にする
            </button>
          </div>
        )}
        {spec?.tooltip && <div className="hint">{spec.tooltip}</div>}
      </div>

      <div className="field">
        <label>
          <span>既定値</span>
          {def.default !== undefined && def.default !== null && (
            <button
              className="ghost"
              style={{ marginLeft: "auto", padding: "0 6px" }}
              onClick={() => onChange({ default: undefined })}
              title="既定値を消す"
            >
              クリア
            </button>
          )}
        </label>
        <ParamInput
          def={def}
          value={def.default}
          onChange={(v) => onChange({ default: v })}
        />
        <div className="hint">
          ジョブ作成時の初期値になります。ジョブ側で未入力なら実行時にもこの値が使われます。
        </div>
      </div>

      <div className="field">
        <label>グループ</label>
        <input
          type="text"
          value={def.group ?? ""}
          placeholder="（なし）"
          onChange={(e) => onChange({ group: e.target.value || undefined })}
        />
      </div>

      <div className="row" style={{ marginBottom: 9, gap: 14 }}>
        <label className="row" style={{ cursor: "pointer" }}>
          <input
            type="checkbox"
            checked={def.required}
            onChange={(e) => onChange({ required: e.target.checked })}
          />
          <span>必須</span>
        </label>
        <label className="row" style={{ cursor: "pointer" }} title="ジョブ一覧に列として表示">
          <input
            type="checkbox"
            checked={def.pinned}
            onChange={(e) => onChange({ pinned: e.target.checked })}
          />
          <span>一覧に表示</span>
        </label>
      </div>

      {numeric && (
        <div className="row" style={{ marginBottom: 9 }}>
          <NumOpt label="最小" value={o.min} onChange={(v) => setOpt({ min: v })} />
          <NumOpt label="最大" value={o.max} onChange={(v) => setOpt({ max: v })} />
          {def.type !== "seed" && (
            <NumOpt label="刻み" value={o.step} onChange={(v) => setOpt({ step: v })} />
          )}
        </div>
      )}

      {def.type === "enum" && (
        <div className="field">
          <label>
            <span>選択肢（1 行に 1 つ）</span>
            {spec?.choices && spec.choices.length > 0 && (
              <button
                className="ghost"
                style={{ marginLeft: "auto", padding: "0 6px" }}
                onClick={() => setOpt({ choices: spec.choices })}
                title="ComfyUI が申告している一覧で置き換える"
              >
                ComfyUI から取得 ({spec.choices.length})
              </button>
            )}
          </label>
          <textarea
            rows={5}
            value={(o.choices ?? []).join("\n")}
            onChange={(e) =>
              setOpt({ choices: e.target.value.split("\n").map((s) => s.trim()).filter(Boolean) })
            }
          />
        </div>
      )}

      {def.type === "color" && (
        <div className="field">
          <label>出力形式</label>
          <select
            value={o.format ?? "hex"}
            onChange={(e) => setOpt({ format: e.target.value as never })}
          >
            <option value="hex">#RRGGBB</option>
            <option value="hexNoHash">RRGGBB</option>
            <option value="rgbTuple">[R, G, B]</option>
          </select>
        </div>
      )}

      {pathy && (
        <>
          {def.type !== "dirPath" && (
            <div className="field">
              <label>許可する拡張子（カンマ区切り）</label>
              <input
                type="text"
                value={(o.extensions ?? []).join(", ")}
                placeholder="mp4, mov, webm"
                onChange={(e) =>
                  setOpt({
                    extensions: e.target.value
                      .split(",")
                      .map((s) => s.trim().replace(/^\./, ""))
                      .filter(Boolean),
                  })
                }
              />
            </div>
          )}
          <label className="row" style={{ cursor: "pointer", marginBottom: 9 }}>
            <input
              type="checkbox"
              checked={o.mustExist ?? def.type === "comfyInputFile"}
              onChange={(e) => setOpt({ mustExist: e.target.checked })}
            />
            <span>実行前に存在を確認する</span>
          </label>
        </>
      )}

      {(def.type === "string" || def.type === "text") && (
        <div className="row" style={{ marginBottom: 9 }}>
          <NumOpt label="最大文字数" value={o.maxLength} onChange={(v) => setOpt({ maxLength: v })} />
          {def.type === "text" && (
            <NumOpt label="行数" value={o.rows} onChange={(v) => setOpt({ rows: v })} />
          )}
        </div>
      )}
    </div>
  );
}

function NumOpt({
  label,
  value,
  onChange,
}: {
  label: string;
  value: number | undefined;
  onChange: (v: number | undefined) => void;
}) {
  return (
    <div className="field" style={{ flex: 1, marginBottom: 0 }}>
      <label>{label}</label>
      <input
        type="number"
        value={value ?? ""}
        onChange={(e) => onChange(e.target.value === "" ? undefined : Number(e.target.value))}
      />
    </div>
  );
}

function Panel({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div
      style={{
        border: "1px solid var(--border)",
        borderRadius: 5,
        display: "flex",
        flexDirection: "column",
        minHeight: 0,
      }}
    >
      <div className="pane-header" style={{ borderRadius: "4px 4px 0 0" }}>
        {title}
      </div>
      <div style={{ padding: 8, minHeight: 0 }}>{children}</div>
    </div>
  );
}

// ---------------------------------------------------------------------------

/** 利用者が意図を込めて選ぶ型。ComfyUI の申告で上書きしない。 */
const INTENTIONAL_TYPES: ParamType[] = [
  "seed",
  "filePath",
  "dirPath",
  "comfyInputFile",
  "color",
];

/**
 * ComfyUI が申告した入力仕様をパラメータ定義に反映する (SPEC §5.5)。
 *
 * 選択肢つきの入力を `enum` に寄せ、数値入力には範囲を当てる。
 * ファイルパスやシードのように利用者が明示的に選んだ型は壊さない。
 */
function applySpec(def: ParamDef, spec: InputSpec | undefined): ParamDef {
  if (!spec) return def;
  const options: ParamOptions = { ...def.options };
  let type = def.type;
  const intentional = INTENTIONAL_TYPES.includes(def.type);

  if (spec.choices && spec.choices.length > 0) {
    options.choices = spec.choices;
    if (!intentional) type = "enum";
  } else if (!intentional && spec.typeName) {
    switch (spec.typeName) {
      case "INT":
        type = "int";
        break;
      case "FLOAT":
        type = "float";
        break;
      case "BOOLEAN":
        type = "bool";
        break;
      case "STRING":
        // 複数行指定があれば textarea、なければ現在の選択を尊重する
        type = spec.multiline || type === "text" ? "text" : "string";
        break;
    }
  }

  if (type === "int" || type === "float" || type === "seed") {
    if (spec.min !== undefined) options.min = spec.min;
    if (spec.max !== undefined) {
      // ComfyUI は seed の上限に u64 最大値 (1.8e19) を申告してくる。
      // JavaScript の安全整数を超えると値がずれるので 2^53-1 で頭打ちにする。
      options.max = Math.min(spec.max, MAX_SAFE_SEED);
    }
    if (spec.step !== undefined && type !== "seed") options.step = spec.step;
  }

  return { ...def, type, options };
}

function nextParamId(params: ParamDef[]): string {
  let n = params.length + 1;
  const ids = new Set(params.map((p) => p.id));
  let id = `p-${String(n).padStart(4, "0")}`;
  while (ids.has(id)) {
    n += 1;
    id = `p-${String(n).padStart(4, "0")}`;
  }
  return id;
}

/** 2^53-1。JavaScript が誤差なく扱える整数の上限。 */
const MAX_SAFE_SEED = 9007199254740991;

function defaultOptions(type: ParamType) {
  switch (type) {
    case "seed":
      return { min: 0, max: MAX_SAFE_SEED };
    case "filePath":
      return { mustExist: true };
    case "comfyInputFile":
      return { mustExist: true };
    case "dirPath":
      return { mustExist: true };
    default:
      return {};
  }
}

/** Rust 側の `suggest_parameters` と同じ推定を、保存前の source に対して行う。 */
function localSuggest(tpl: JobTemplate): ParamSuggestion[] {
  const out: ParamSuggestion[] = [];
  const src = tpl.source as Record<string, any>;
  for (const [nodeId, node] of Object.entries(src ?? {})) {
    const classType = String(node?.class_type ?? "");
    const nodeTitle = node?._meta?.title as string | undefined;
    const inputs = node?.inputs;
    if (!inputs || typeof inputs !== "object") continue;
    for (const [inputName, value] of Object.entries(inputs)) {
      // 配列・オブジェクトは他ノードへのリンクなのでパラメータ化できない
      if (value !== null && typeof value === "object") continue;
      out.push({
        pointer: `/${escapeToken(nodeId)}/inputs/${escapeToken(inputName)}`,
        nodeId,
        classType,
        nodeTitle,
        inputName,
        currentValue: value,
        suggestedType: guessType(classType, inputName, value),
      });
    }
  }
  return out.sort((a, b) => {
    const na = Number(a.nodeId);
    const nb = Number(b.nodeId);
    if (Number.isFinite(na) && Number.isFinite(nb)) return na - nb;
    return a.nodeId.localeCompare(b.nodeId);
  });
}

function escapeToken(s: string): string {
  return s.replace(/~/g, "~0").replace(/\//g, "~1");
}

function guessType(classType: string, inputName: string, value: unknown): ParamType {
  const n = inputName.toLowerCase();
  if (n === "seed" || n === "noise_seed") return "seed";
  if (n.includes("dir") || n.includes("folder")) return "dirPath";
  if (n.includes("path")) return "filePath";
  if (["LoadImage", "LoadImageMask", "LoadAudio"].includes(classType) && ["image", "audio"].includes(n))
    return "comfyInputFile";
  if (typeof value === "boolean") return "bool";
  if (typeof value === "number") return Number.isInteger(value) ? "int" : "float";
  if (typeof value === "string") {
    if (n.includes("prompt") || n === "text" || value.length > 60) return "text";
    return "string";
  }
  return "string";
}

function pointerExists(root: unknown, pointer: string): boolean {
  if (!pointer.startsWith("/")) return false;
  let cur: any = root;
  for (const rawToken of pointer.slice(1).split("/")) {
    const token = rawToken.replace(/~1/g, "/").replace(/~0/g, "~");
    if (cur === null || typeof cur !== "object") return false;
    if (!(token in cur)) return false;
    cur = cur[token];
  }
  return true;
}

function truncate(s: string, n: number): string {
  return s.length <= n ? s : s.slice(0, n) + "…";
}
