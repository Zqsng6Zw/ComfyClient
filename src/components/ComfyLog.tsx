import { useEffect, useRef, useState } from "react";
import * as api from "../api";

const INTERVAL_MS = 1000;

function levelClass(line: string): string {
  if (/\[(ERROR|CRITICAL)\]|^Traceback|^[\w.]*(Error|Exception)\b|fatal exception/i.test(line))
    return "err";
  if (/\[WARNING\]|\w*Warning:/i.test(line)) return "warn";
  return "";
}

/** ComfyUI の最新ログ (SPEC §3.6)。普段は 1 行、クリックで直近の数行を出す。 */
export default function ComfyLog() {
  const [lines, setLines] = useState<string[]>([]);
  const [expanded, setExpanded] = useState(false);
  const body = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let stopped = false;
    let timer = 0;
    const tick = async () => {
      const next = await api.comfyRecentLog().catch(() => []);
      if (stopped) return;
      // 変化がなければ描き直さない（選択中の文字が外れるのも防ぐ）
      setLines((prev) => (prev.join("\n") === next.join("\n") ? prev : next));
      timer = window.setTimeout(() => void tick(), INTERVAL_MS);
    };
    void tick();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, []);

  useEffect(() => {
    if (body.current) body.current.scrollTop = body.current.scrollHeight;
  }, [lines, expanded]);

  if (lines.length === 0) return null;
  const last = lines[lines.length - 1];

  return (
    <div className="comfylog">
      <button
        className="comfylog-head"
        aria-expanded={expanded}
        title={expanded ? "閉じる" : "クリックで直近のログを表示"}
        onClick={() => setExpanded(!expanded)}
      >
        <span>{expanded ? "▼" : "▲"} ComfyUI</span>
        {!expanded && <span className={`comfylog-last ${levelClass(last)}`}>{last}</span>}
      </button>
      {expanded && (
        <div className="comfylog-body" ref={body}>
          {lines.map((l, i) => (
            <div key={i} className={levelClass(l)}>
              {l}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
