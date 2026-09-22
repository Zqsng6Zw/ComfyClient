import { useMemo } from "react";
import {
  formatDateTime,
  formatDuration,
  pinnedDisplay,
  stateClass,
  stateLabel,
} from "../format";
import type { Job, ParamDef, ProgressEvent } from "../types";

interface Props {
  jobs: Job[];
  /** 表示中のテンプレートでピン留めされたパラメータ (SPEC §8.2) */
  pinned: ParamDef[];
  selected: Set<string>;
  focusedId: string | null;
  progress: Record<string, ProgressEvent>;
  sortBy: string;
  sortDesc: boolean;
  onSort: (col: string) => void;
  onSelect: (next: Set<string>) => void;
  onFocus: (id: string) => void;
  onActivate: (id: string) => void;
}

interface Column {
  key: string;
  label: string;
  width?: number;
  sortable?: boolean;
  numeric?: boolean;
}

export default function JobTable({
  jobs,
  pinned,
  selected,
  focusedId,
  progress,
  sortBy,
  sortDesc,
  onSort,
  onSelect,
  onFocus,
  onActivate,
}: Props) {
  const columns = useMemo<Column[]>(
    () => [
      { key: "state", label: "状態", width: 74, sortable: true },
      { key: "name", label: "名前", sortable: true },
      { key: "template_name", label: "テンプレート", width: 150, sortable: true },
      ...pinned.map((p) => ({
        key: `param:${p.id}`,
        label: p.label,
        width: 130,
      })),
      { key: "created_at", label: "作成", width: 118, sortable: true },
      { key: "duration_ms", label: "所要", width: 74, sortable: true, numeric: true },
      { key: "attempt", label: "試行", width: 48, sortable: true, numeric: true },
    ],
    [pinned],
  );

  const allChecked = jobs.length > 0 && jobs.every((j) => selected.has(j.id));

  const toggleAll = () => {
    if (allChecked) onSelect(new Set());
    else onSelect(new Set(jobs.map((j) => j.id)));
  };

  const click = (e: React.MouseEvent, job: Job, index: number) => {
    const next = new Set(selected);
    if (e.shiftKey && focusedId) {
      const from = jobs.findIndex((j) => j.id === focusedId);
      if (from >= 0) {
        const [a, b] = from < index ? [from, index] : [index, from];
        for (let i = a; i <= b; i++) next.add(jobs[i].id);
      }
    } else if (e.ctrlKey || e.metaKey) {
      next.has(job.id) ? next.delete(job.id) : next.add(job.id);
    } else {
      next.clear();
      next.add(job.id);
    }
    onSelect(next);
    onFocus(job.id);
  };

  if (jobs.length === 0) {
    return (
      <div className="table-wrap">
        <div className="empty-state">
          表示するジョブがありません。
          <br />
          テンプレートを選んで「ジョブを追加」、または「バッチ生成」で作成してください。
        </div>
      </div>
    );
  }

  return (
    <div className="table-wrap">
      <table className="jobs">
        <colgroup>
          <col style={{ width: 30 }} />
          {columns.map((c) => (
            <col key={c.key} style={c.width ? { width: c.width } : undefined} />
          ))}
        </colgroup>
        <thead>
          <tr>
            <th className="col-check">
              <input
                type="checkbox"
                checked={allChecked}
                onChange={toggleAll}
                title="表示中のすべてを選択"
              />
            </th>
            {columns.map((c) => (
              <th
                key={c.key}
                className={c.numeric ? "num" : undefined}
                onClick={() => c.sortable && onSort(c.key)}
                title={c.sortable ? "クリックで並べ替え" : undefined}
              >
                {c.label}
                {sortBy === c.key && (sortDesc ? " ▼" : " ▲")}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {jobs.map((job, i) => {
            const prog = progress[job.id];
            return (
              <tr
                key={job.id}
                className={`${selected.has(job.id) ? "selected" : ""} ${
                  focusedId === job.id ? "focused" : ""
                }`}
                onClick={(e) => click(e, job, i)}
                onDoubleClick={() => onActivate(job.id)}
              >
                <td className="col-check" onClick={(e) => e.stopPropagation()}>
                  <input
                    type="checkbox"
                    checked={selected.has(job.id)}
                    onChange={() => {
                      const next = new Set(selected);
                      next.has(job.id) ? next.delete(job.id) : next.add(job.id);
                      onSelect(next);
                    }}
                  />
                </td>
                <td>
                  {job.state === "running" && prog && prog.max > 0 ? (
                    <div className="progress" title={`${prog.value}/${prog.max}`}>
                      <span style={{ width: `${(prog.value / prog.max) * 100}%` }} />
                    </div>
                  ) : (
                    <span className={`badge ${stateClass(job)}`}>{stateLabel(job)}</span>
                  )}
                </td>
                <td title={job.name}>{job.name}</td>
                <td title={job.templateName}>{job.templateName}</td>
                {pinned.map((p) => {
                  const text = pinnedDisplay(job, p.id);
                  const rolled = job.resolvedValues?.[p.id] !== undefined;
                  return (
                    <td
                      key={p.id}
                      title={rolled ? `${text}（実行時に確定した値）` : text}
                      style={rolled ? undefined : { color: "var(--fg-dim)" }}
                    >
                      {text}
                    </td>
                  );
                })}
                <td>{formatDateTime(job.createdAt)}</td>
                <td className="num">{formatDuration(job.durationMs)}</td>
                <td className="num">
                  {job.attempt > 0 ? `${job.attempt}/${job.maxRetry}` : ""}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
