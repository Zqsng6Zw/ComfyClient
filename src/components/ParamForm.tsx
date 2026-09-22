import { useMemo } from "react";
import ParamField from "./ParamField";
import type { JobTemplate, ParamValues } from "../types";

interface Props {
  template: JobTemplate;
  values: ParamValues;
  onChange: (values: ParamValues) => void;
  disabled?: boolean;
  /** 特定のパラメータだけ表示する（バッチ生成で軸に使うものを隠す等） */
  hiddenIds?: string[];
}

export default function ParamForm({
  template,
  values,
  onChange,
  disabled,
  hiddenIds,
}: Props) {
  const groups = useMemo(() => {
    const visible = template.parameters
      .filter((p) => !hiddenIds?.includes(p.id))
      .slice()
      .sort((a, b) => a.order - b.order || a.label.localeCompare(b.label));

    const map = new Map<string, typeof visible>();
    for (const p of visible) {
      const key = p.group?.trim() || "";
      if (!map.has(key)) map.set(key, []);
      map.get(key)!.push(p);
    }
    return [...map.entries()];
  }, [template, hiddenIds]);

  if (template.parameters.length === 0) {
    return (
      <div className="empty-state">
        このテンプレートにはパラメータが定義されていません。
        <br />
        テンプレートを編集して、置き換えたい入力を追加してください。
      </div>
    );
  }

  return (
    <>
      {groups.map(([group, params]) => (
        <div key={group}>
          {group && (
            <div
              style={{
                fontSize: 11,
                color: "var(--fg-faint)",
                margin: "10px 0 5px",
                borderBottom: "1px solid var(--border)",
                paddingBottom: 2,
              }}
            >
              {group}
            </div>
          )}
          {params.map((p) => (
            <ParamField
              key={p.id}
              def={p}
              value={values[p.id] ?? p.default}
              disabled={disabled}
              onChange={(v) => onChange({ ...values, [p.id]: v })}
            />
          ))}
        </div>
      ))}
    </>
  );
}
