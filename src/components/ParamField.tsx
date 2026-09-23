import { useEffect, useRef } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { registerDropTarget } from "../dragdrop";
import { asSeed, baseName } from "../format";
import type { ParamDef, SeedMode } from "../types";

interface Props {
  def: ParamDef;
  value: unknown;
  onChange: (v: unknown) => void;
  disabled?: boolean;
  showPointer?: boolean;
}

const MAX_SEED = 9007199254740991; // 2^53 - 1

export default function ParamField({
  def,
  value,
  onChange,
  disabled,
  showPointer = true,
}: Props) {
  return (
    <div className="field">
      <label>
        <span>{def.label || def.id}</span>
        {def.required && <span className="req" title="必須">*</span>}
        {showPointer && <span className="ptr">{def.pointer}</span>}
      </label>
      <ParamInput def={def} value={value} onChange={onChange} disabled={disabled} />
    </div>
  );
}

/** ラベル抜きの入力ウィジェットだけ。テンプレートの既定値編集などで再利用する。 */
export function ParamInput({ def, value, onChange, disabled }: Props) {
  const o = def.options ?? {};

  switch (def.type) {
    case "text":
      return (
        <textarea
          rows={o.rows ?? 4}
          value={str(value)}
          disabled={disabled}
          maxLength={o.maxLength}
          onChange={(e) => onChange(e.target.value)}
        />
      );

    case "bool":
      return (
        <label className="row" style={{ cursor: "pointer" }}>
          <input
            type="checkbox"
            checked={bool(value)}
            disabled={disabled}
            onChange={(e) => onChange(e.target.checked)}
          />
          <span style={{ color: "var(--fg-dim)" }}>{bool(value) ? "有効" : "無効"}</span>
        </label>
      );

    case "enum": {
      // 選択肢は環境依存なので書き出しに含めない (SPEC §11.2)。取り込んだ直後や
      // モデルを入れ替えたあとは、いま入っている値が選択肢に無いことがある。
      // 候補に足しておかないと、開いただけで値が消えたように見えてしまう。
      const current = str(value);
      const choices = o.choices ?? [];
      const list =
        current && !choices.includes(current) ? [current, ...choices] : choices;
      return (
        <select
          value={current}
          disabled={disabled}
          onChange={(e) => onChange(e.target.value)}
        >
          <option value="">（未選択）</option>
          {list.map((c) => (
            <option key={c} value={c}>
              {c}
            </option>
          ))}
        </select>
      );
    }

    case "int":
    case "float":
      return (
        <NumberInput def={def} value={value} onChange={onChange} disabled={disabled} />
      );

    case "seed":
      return <SeedInput value={value} onChange={onChange} disabled={disabled} />;

    case "color":
      return <ColorInput value={value} onChange={onChange} disabled={disabled} />;

    case "filePath":
    case "dirPath":
    case "comfyInputFile":
      return <PathInput def={def} value={value} onChange={onChange} disabled={disabled} />;

    default:
      return (
        <input
          type="text"
          value={str(value)}
          disabled={disabled}
          maxLength={o.maxLength}
          onChange={(e) => onChange(e.target.value)}
        />
      );
  }
}

function NumberInput({ def, value, onChange, disabled }: Props) {
  const o = def.options ?? {};
  const isInt = def.type === "int";
  const step = o.step ?? (isInt ? 1 : 0.01);
  const hasRange = o.min !== undefined && o.max !== undefined;
  const n = num(value);

  const commit = (raw: string) => {
    if (raw.trim() === "") {
      onChange(null);
      return;
    }
    const v = Number(raw);
    if (!Number.isFinite(v)) return;
    onChange(isInt ? Math.round(v) : v);
  };

  return (
    <div className="row">
      <input
        type="number"
        value={n === undefined ? "" : n}
        min={o.min}
        max={o.max}
        step={step}
        disabled={disabled}
        onChange={(e) => commit(e.target.value)}
        style={hasRange ? { width: 110, flex: "none" } : undefined}
      />
      {hasRange && (
        <input
          type="range"
          min={o.min}
          max={o.max}
          step={step}
          value={n ?? o.min ?? 0}
          disabled={disabled}
          onChange={(e) => commit(e.target.value)}
          style={{ flex: 1, padding: 0, border: "none", background: "transparent" }}
        />
      )}
    </div>
  );
}

/** SPEC §5.2: seed は単なる整数入力ではなく、モードを持つ専用ウィジェット。 */
function SeedInput({ value, onChange, disabled }: Omit<Props, "def">) {
  const s = asSeed(value);
  const setMode = (mode: SeedMode) =>
    onChange({ mode, value: mode === "random" ? undefined : (s.value ?? 0) });

  return (
    <>
      <div className="row">
        <select
          value={s.mode}
          disabled={disabled}
          onChange={(e) => setMode(e.target.value as SeedMode)}
          style={{ width: 130, flex: "none" }}
        >
          <option value="random">ランダム</option>
          <option value="fixed">固定値</option>
          <option value="increment">連番</option>
          <option value="decrement">逆連番</option>
        </select>
        {s.mode !== "random" && (
          <>
            <input
              type="number"
              value={s.value ?? 0}
              min={0}
              max={MAX_SEED}
              disabled={disabled}
              onChange={(e) => onChange({ mode: s.mode, value: Math.floor(Number(e.target.value) || 0) })}
              style={{ flex: 1 }}
            />
            <button
              className="ghost"
              disabled={disabled}
              title="ランダムな値を入れる"
              onClick={() =>
                onChange({ mode: s.mode, value: Math.floor(Math.random() * MAX_SEED) })
              }
            >
              🎲
            </button>
          </>
        )}
      </div>
      {s.mode === "random" && (
        <div className="hint">実行直前に生成され、確定値はジョブに記録されます。</div>
      )}
      {(s.mode === "increment" || s.mode === "decrement") && (
        <div className="hint">
          バッチ生成の軸に使うと基準値から連番になります。単体実行では基準値がそのまま使われます。
        </div>
      )}
    </>
  );
}

function ColorInput({ value, onChange, disabled }: Omit<Props, "def">) {
  const text = str(value) || "#000000";
  const hex = /^#[0-9a-f]{6}$/i.test(text) ? text : "#000000";
  return (
    <div className="row">
      <input
        type="color"
        value={hex}
        disabled={disabled}
        onChange={(e) => onChange(e.target.value)}
        style={{ width: 44, height: 28, padding: 2, flex: "none" }}
      />
      <input
        type="text"
        value={text}
        disabled={disabled}
        placeholder="#RRGGBB"
        onChange={(e) => onChange(e.target.value)}
      />
    </div>
  );
}

/**
 * ファイル／フォルダのパス入力。
 * OS ネイティブのダイアログと Tauri の D&D から絶対パスを受け取る (SPEC §5.3)。
 */
function PathInput({ def, value, onChange, disabled }: Props) {
  const zoneRef = useRef<HTMLDivElement>(null);
  const isDir = def.type === "dirPath";
  const path = str(value);

  useEffect(() => {
    const el = zoneRef.current;
    if (!el || disabled) return;
    return registerDropTarget(el, (paths) => {
      if (paths.length > 0) onChange(paths[0]);
    });
  }, [onChange, disabled]);

  const browse = async () => {
    const exts = (def.options?.extensions ?? []).map((e) => e.replace(/^\./, ""));
    const picked = await open({
      directory: isDir,
      multiple: false,
      filters: exts.length > 0 ? [{ name: "対応ファイル", extensions: exts }] : undefined,
    });
    if (typeof picked === "string") onChange(picked);
  };

  return (
    <>
      <div className="row">
        <div
          ref={zoneRef}
          className={`dropzone ${path ? "" : "empty"}`}
          title={path || undefined}
        >
          {path ? baseName(path) : isDir ? "フォルダをドロップ" : "ファイルをドロップ"}
        </div>
        <button className="ghost" onClick={browse} disabled={disabled} title="参照">
          📁
        </button>
        {path && (
          <button
            className="ghost"
            onClick={() => onChange("")}
            disabled={disabled}
            title="クリア"
          >
            ✕
          </button>
        )}
      </div>
      {path && <div className="hint mono">{path}</div>}
      {def.type === "comfyInputFile" && (
        <div className="hint">実行時に ComfyUI の input/ へアップロードされます。</div>
      )}
    </>
  );
}

function str(v: unknown): string {
  if (v === null || v === undefined) return "";
  return typeof v === "string" ? v : String(v);
}

function num(v: unknown): number | undefined {
  if (typeof v === "number") return v;
  if (typeof v === "string" && v.trim() !== "") {
    const n = Number(v);
    return Number.isFinite(n) ? n : undefined;
  }
  return undefined;
}

function bool(v: unknown): boolean {
  if (typeof v === "boolean") return v;
  if (typeof v === "number") return v !== 0;
  if (typeof v === "string") return ["true", "1", "yes", "on"].includes(v.toLowerCase());
  return false;
}
