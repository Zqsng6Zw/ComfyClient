import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import * as api from "../api";
import Modal from "./Modal";
import { useToast } from "./Toasts";
import type { AppPaths, ConnectionStatus, Settings } from "../types";

interface Props {
  onClose: () => void;
  onSaved: (s: Settings) => void;
}

export default function SettingsDialog({ onClose, onSaved }: Props) {
  const toast = useToast();
  const [s, setS] = useState<Settings | null>(null);
  const [paths, setPaths] = useState<AppPaths | null>(null);
  const [probe, setProbe] = useState<ConnectionStatus | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api.getSettings().then(setS).catch((e) => toast.error(api.errText(e)));
    api.appPaths().then(setPaths).catch(() => {});
  }, [toast]);

  if (!s) {
    return (
      <Modal title="設定" width={620} onClose={onClose}>
        <div className="empty-state">読み込み中…</div>
      </Modal>
    );
  }

  const save = async () => {
    setBusy(true);
    try {
      const next = await api.updateSettings(s);
      toast.success("設定を保存しました");
      onSaved(next);
      onClose();
    } catch (e) {
      toast.error(api.errText(e));
    } finally {
      setBusy(false);
    }
  };

  const test = async () => {
    setBusy(true);
    try {
      // 保存してから接続確認する（未保存の URL でテストしても意味がないため）
      await api.updateSettings(s);
      setProbe(await api.testConnection());
    } catch (e) {
      toast.error(api.errText(e));
    } finally {
      setBusy(false);
    }
  };

  const pickTemplatesDir = async () => {
    const dir = await open({ directory: true, multiple: false });
    if (typeof dir === "string") {
      setS({ ...s, paths: { ...s.paths, templatesDir: dir } });
    }
  };

  return (
    <Modal
      title="設定"
      width={640}
      onClose={onClose}
      footer={
        <>
          <button className="primary" onClick={save} disabled={busy}>
            保存
          </button>
          <button onClick={test} disabled={busy}>
            接続テスト
          </button>
          <button onClick={onClose}>キャンセル</button>
        </>
      }
    >
      <Group title="ComfyUI 接続">
        <Field label="ベース URL" hint="エンドポイントではなくベース URL を指定します">
          <input
            type="text"
            className="mono"
            value={s.comfyui.baseUrl}
            onChange={(e) => setS({ ...s, comfyui: { ...s.comfyui, baseUrl: e.target.value } })}
          />
        </Field>
        <div className="row">
          <Field label="API プレフィックス" hint="auto なら起動時に自動判定します">
            <select
              value={s.comfyui.apiPrefix}
              onChange={(e) =>
                setS({ ...s, comfyui: { ...s.comfyui, apiPrefix: e.target.value as never } })
              }
            >
              <option value="auto">自動判定</option>
              <option value="none">なし (/prompt)</option>
              <option value="api">/api (/api/prompt)</option>
            </select>
          </Field>
          <Field label="タイムアウト（秒）">
            <input
              type="number"
              min={1}
              value={s.comfyui.requestTimeoutSec}
              onChange={(e) =>
                setS({
                  ...s,
                  comfyui: { ...s.comfyui, requestTimeoutSec: Number(e.target.value) || 30 },
                })
              }
            />
          </Field>
          <Field label="履歴ポーリング間隔（ms）">
            <input
              type="number"
              min={250}
              step={250}
              value={s.polling.historyIntervalMs}
              onChange={(e) =>
                setS({ ...s, polling: { historyIntervalMs: Number(e.target.value) || 2000 } })
              }
            />
          </Field>
        </div>
        {probe && (
          <div className={probe.httpOk ? "hint" : "err-text"}>
            {probe.httpOk
              ? `接続成功（プレフィックス: ${probe.apiPrefix || "なし"}／キュー残 ${probe.queueRemaining ?? 0}）`
              : probe.message}
          </div>
        )}
      </Group>

      <Group title="実行">
        <div className="row">
          <Field label="既定のリトライ回数">
            <input
              type="number"
              min={0}
              value={s.retry.maxRetry}
              onChange={(e) =>
                setS({ ...s, retry: { ...s.retry, maxRetry: Number(e.target.value) || 0 } })
              }
            />
          </Field>
          <Field label="先読み投入数" hint="0 なら完全逐次">
            <input
              type="number"
              min={0}
              max={3}
              value={s.execution.lookahead}
              onChange={(e) =>
                setS({
                  ...s,
                  execution: {
                    ...s.execution,
                    lookahead: Math.max(0, Math.min(3, Number(e.target.value) || 0)),
                  },
                })
              }
            />
          </Field>
        </div>
        <div className="row">
          <Field label="接続エラー時のバックオフ（秒・カンマ区切り）">
            <input
              type="text"
              className="mono"
              value={s.retry.backoffConnection.join(", ")}
              onChange={(e) =>
                setS({ ...s, retry: { ...s.retry, backoffConnection: parseNums(e.target.value) } })
              }
            />
          </Field>
          <Field label="実行エラー時のバックオフ（秒）">
            <input
              type="text"
              className="mono"
              value={s.retry.backoffRuntime.join(", ")}
              onChange={(e) =>
                setS({ ...s, retry: { ...s.retry, backoffRuntime: parseNums(e.target.value) } })
              }
            />
          </Field>
        </div>
        <Check
          checked={s.execution.stopOnFailure}
          onChange={(v) => setS({ ...s, execution: { ...s.execution, stopOnFailure: v } })}
          label="失敗したら後続の実行を中止する"
        />
      </Group>

      <Group title="パスとバッチ">
        <Field label="テンプレート格納フォルダ" hint="空なら既定の場所を使います">
          <div className="row">
            <input
              type="text"
              className="mono"
              style={{ flex: 1 }}
              placeholder={paths?.templatesDir ?? ""}
              value={s.paths.templatesDir ?? ""}
              onChange={(e) =>
                setS({ ...s, paths: { ...s.paths, templatesDir: e.target.value || null } })
              }
            />
            <button className="ghost" onClick={pickTemplatesDir}>
              📁
            </button>
            {paths && (
              <button className="ghost" onClick={() => void api.openPath(paths.templatesDir)}>
                開く
              </button>
            )}
          </div>
        </Field>
        <div className="field">
          <label>テンプレートのごみ箱</label>
          <div className="row">
            <span className="hint" style={{ flex: 1 }}>
              削除したテンプレートは <code>.trash</code> フォルダに残ります。
            </span>
            <button
              className="danger"
              onClick={async () => {
                // 物理削除は取り消せないので確認する (SPEC §4.5)
                if (!window.confirm("テンプレートのごみ箱を空にします。\nこの操作は取り消せません。"))
                  return;
                try {
                  const n = await api.emptyTemplateTrash();
                  toast.success(`${n} 件を完全に削除しました`);
                } catch (e) {
                  toast.error(api.errText(e));
                }
              }}
            >
              ごみ箱を空にする
            </button>
          </div>
        </div>
        <Check
          checked={s.paths.normalizeSeparator}
          onChange={(v) => setS({ ...s, paths: { ...s.paths, normalizeSeparator: v } })}
          label="Windows パスの ¥ を / に正規化する"
        />
        <div className="row">
          <Field label="バッチ生成の警告しきい値">
            <input
              type="number"
              min={1}
              value={s.batch.maxGenerate}
              onChange={(e) =>
                setS({ ...s, batch: { maxGenerate: Number(e.target.value) || 500 } })
              }
            />
          </Field>
        </div>
        <Check
          checked={s.ui.hideCompletedByDefault}
          onChange={(v) => setS({ ...s, ui: { hideCompletedByDefault: v } })}
          label="起動時は実行完了ジョブを非表示にする"
        />
      </Group>

      {paths && (
        <Group title="データの場所">
          <dl className="kv">
            <dt>データベース</dt>
            <dd className="mono">{paths.databasePath}</dd>
            <dt>設定ファイル</dt>
            <dd className="mono">{paths.settingsPath}</dd>
          </dl>
          <button style={{ marginTop: 6 }} onClick={() => void api.openPath(paths.appDataDir)}>
            データフォルダを開く
          </button>
        </Group>
      )}
    </Modal>
  );
}

function Group({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section style={{ marginBottom: 16 }}>
      <h4
        style={{
          margin: "0 0 8px",
          fontSize: 12,
          color: "var(--fg-dim)",
          borderBottom: "1px solid var(--border)",
          paddingBottom: 3,
        }}
      >
        {title}
      </h4>
      {children}
    </section>
  );
}

function Field({
  label,
  hint,
  children,
}: {
  label: string;
  hint?: string;
  children: React.ReactNode;
}) {
  return (
    <div className="field" style={{ flex: 1 }}>
      <label>{label}</label>
      {children}
      {hint && <div className="hint">{hint}</div>}
    </div>
  );
}

function Check({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label: string;
}) {
  return (
    <label className="row" style={{ cursor: "pointer", marginBottom: 9 }}>
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      <span>{label}</span>
    </label>
  );
}

function parseNums(s: string): number[] {
  return s
    .split(",")
    .map((x) => Number(x.trim()))
    .filter((n) => Number.isFinite(n) && n >= 0);
}
