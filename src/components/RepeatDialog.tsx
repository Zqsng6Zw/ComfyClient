import { useState } from "react";
import * as api from "../api";
import Modal from "./Modal";
import { useToast } from "./Toasts";
import type { Job } from "../types";

interface Props {
  jobs: Job[];
  onClose: () => void;
  onCreated: () => void;
}

const PRESETS = [1, 4, 10, 25];

/**
 * 「ランダムシードで N 回」をジョブの複製として実現する。
 *
 * 1 ジョブ 1 実行を崩さずに済むうえ、各ジョブはシードが固定されるので
 * リトライしても同じ絵で再試行される (SPEC §6.4)。
 */
export default function RepeatDialog({ jobs, onClose, onCreated }: Props) {
  const toast = useToast();
  const [count, setCount] = useState(1);
  const [busy, setBusy] = useState(false);
  // 再抽選は「コピーごとに別々のシードを配る」ための操作なので、
  // 1 件だけの複製では意味がない。利用者が触るまでは件数に追従させる。
  const [rerollOverride, setRerollOverride] = useState<boolean | null>(null);
  const reroll = rerollOverride ?? count > 1;

  const total = jobs.length * count;

  const run = async () => {
    setBusy(true);
    try {
      const n = await api.duplicateJobs(
        jobs.map((j) => j.id),
        count,
        reroll,
      );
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
      title="ジョブを複製"
      width={460}
      onClose={onClose}
      footer={
        <>
          <button className="primary" onClick={run} disabled={busy}>
            {total} 件を作成
          </button>
          <button onClick={onClose}>キャンセル</button>
        </>
      }
    >
      <div className="field">
        <label>元のジョブ</label>
        <div className="hint">
          {jobs.length === 1 ? jobs[0].name : `${jobs.length} 件を選択中`}
        </div>
      </div>

      <div className="field">
        <label>1 件あたりの複製数</label>
        <div className="row">
          {PRESETS.map((n) => (
            <span
              key={n}
              className={`chip ${count === n ? "on" : ""}`}
              onClick={() => setCount(n)}
            >
              {n}
            </span>
          ))}
          <input
            type="number"
            min={1}
            max={500}
            value={count}
            onChange={(e) =>
              setCount(Math.max(1, Math.min(500, Number(e.target.value) || 1)))
            }
            style={{ width: 80 }}
          />
        </div>
      </div>

      <label className="row" style={{ cursor: "pointer", marginBottom: 9 }}>
        <input
          type="checkbox"
          checked={reroll}
          onChange={(e) => setRerollOverride(e.target.checked)}
        />
        <span>ランダム指定のシードを複製ごとに抽選する</span>
      </label>

      <div className="hint">
        {reroll
          ? "各コピーに別々のシードが固定されます。一覧で値を見比べられ、リトライしても同じシードで再試行されます。ランダム指定は失われます。"
          : "指定をそのまま複製します。ランダム指定はランダムのまま残り、実行のたびに違うシードが引かれます。"}
      </div>
    </Modal>
  );
}
