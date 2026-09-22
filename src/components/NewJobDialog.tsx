import { useEffect, useState } from "react";
import * as api from "../api";
import Modal from "./Modal";
import ParamForm from "./ParamForm";
import { useToast } from "./Toasts";
import type { JobTemplate, ParamValues } from "../types";

interface Props {
  templateId: string;
  onClose: () => void;
  onCreated: () => void;
}

export default function NewJobDialog({ templateId, onClose, onCreated }: Props) {
  const toast = useToast();
  const [tpl, setTpl] = useState<JobTemplate | null>(null);
  const [values, setValues] = useState<ParamValues>({});
  const [name, setName] = useState("");
  const [count, setCount] = useState(1);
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
        setValues(init);
        setName(t.name);
      })
      .catch((e) => toast.error(api.errText(e)));
  }, [templateId, toast]);

  const create = async () => {
    if (!tpl) return;
    setBusy(true);
    try {
      for (let i = 0; i < count; i++) {
        await api.createJob({
          name: count === 1 ? name : `${name} #${String(i + 1).padStart(2, "0")}`,
          templateId: tpl.id,
          paramValues: values,
        });
      }
      toast.success(`${count} 件のジョブを作成しました`);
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
      title="ジョブを追加"
      width={560}
      onClose={onClose}
      footer={
        <>
          <button className="primary" onClick={create} disabled={busy || !tpl}>
            作成
          </button>
          <button onClick={onClose}>キャンセル</button>
        </>
      }
    >
      {!tpl ? (
        <div className="empty-state">読み込み中…</div>
      ) : (
        <>
          <div style={{ display: "flex", gap: 10 }}>
            <div className="field" style={{ flex: 1 }}>
              <label>ジョブ名</label>
              <input type="text" value={name} onChange={(e) => setName(e.target.value)} />
            </div>
            <div className="field" style={{ width: 90 }}>
              <label>件数</label>
              <input
                type="number"
                min={1}
                max={200}
                value={count}
                onChange={(e) => setCount(Math.max(1, Math.min(200, Number(e.target.value) || 1)))}
              />
            </div>
          </div>
          {count > 1 && (
            <div className="hint" style={{ marginBottom: 10 }}>
              同じ内容で {count} 件作成します。シードが「ランダム」なら実行時に別々の値になります。
            </div>
          )}
          <ParamForm template={tpl} values={values} onChange={setValues} />
        </>
      )}
    </Modal>
  );
}
