import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import * as api from "../api";
import Modal from "./Modal";
import { useToast } from "./Toasts";
import type { AppPaths, ConnectionStatus, LaunchMode, Settings } from "../types";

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

  const setLaunch = (patch: Partial<Settings["launch"]>) =>
    setS({ ...s, launch: { ...s.launch, ...patch } });

  const pickLaunchBat = async () => {
    const path = await open({
      multiple: false,
      filters: [{ name: "バッチファイル", extensions: ["bat", "cmd"] }],
    });
    if (typeof path !== "string") return;
    try {
      const { warnings, ...cmd } = await api.readLaunchBat(path);
      setLaunch(cmd);
      for (const w of warnings) toast.warn(w);
    } catch (e) {
      toast.error(api.errText(e));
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

      <Group title="ComfyUI の自動起動">
        <div className="row">
          <Field label="起動するタイミング" hint="「自動では起動しない」以外なら、ジョブの実行中に落ちたときも起動し直します">
            <select
              value={s.launch.mode}
              onChange={(e) => setLaunch({ mode: e.target.value as LaunchMode })}
            >
              <option value="onRun">ジョブの実行時</option>
              <option value="onAppStart">ComfyClient の起動時</option>
              <option value="off">自動では起動しない</option>
            </select>
          </Field>
          <button onClick={pickLaunchBat}>.bat から読み取る…</button>
        </div>
        <Field label="プログラム" hint="空なら自動起動は無効です。ベース URL がこの PC の場合だけ働きます">
          <input
            type="text"
            className="mono"
            placeholder=".\python_embeded\python.exe"
            value={s.launch.program}
            onChange={(e) => setLaunch({ program: e.target.value })}
          />
        </Field>
        <Field label="引数">
          <input
            type="text"
            className="mono"
            placeholder="-s ComfyUI\main.py --windows-standalone-build"
            value={s.launch.args}
            onChange={(e) => setLaunch({ args: e.target.value })}
          />
        </Field>
        <Field label="作業フォルダ">
          <input
            type="text"
            className="mono"
            value={s.launch.workingDir}
            onChange={(e) => setLaunch({ workingDir: e.target.value })}
          />
        </Field>
        <div className="row">
          <Field label="応答を待つ上限（秒）">
            <input
              type="number"
              min={1}
              value={s.launch.readyTimeoutSec}
              onChange={(e) => setLaunch({ readyTimeoutSec: Number(e.target.value) || 300 })}
            />
          </Field>
          <Field label="再起動の上限（10 分あたり）">
            <input
              type="number"
              min={0}
              value={s.launch.maxRestarts}
              onChange={(e) => setLaunch({ maxRestarts: Math.max(0, Number(e.target.value) || 0) })}
            />
          </Field>
        </div>
        <Check
          checked={s.launch.restartEachJob}
          disabled={s.launch.mode === "off" || !s.launch.program.trim()}
          onChange={(v) => setLaunch({ restartEachJob: v })}
          label="ジョブごとに ComfyUI を起動し直す"
          hint="ジョブを重ねるとメモリが足りなくなる場合に使います。ジョブの間に起動の待ち時間が入り、先読み投入は働きません"
        />
        <Check
          checked={s.launch.stopOnExit}
          onChange={(v) => setLaunch({ stopOnExit: v })}
          label="ComfyClient を閉じるときに ComfyUI も止める"
          hint="ジョブの実行中や、ブラウザからの処理がキューにあるときは止めずに残します"
        />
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
        <Field
          label="リトライしても失敗したとき"
          hint="実行バーの「失敗時」と同じ設定です。停止した場合、残りのジョブは未実行のまま残ります"
        >
          <select
            value={s.execution.stopOnFailure ? "stop" : "skip"}
            onChange={(e) =>
              setS({
                ...s,
                execution: { ...s.execution, stopOnFailure: e.target.value === "stop" },
              })
            }
          >
            <option value="stop">全体を停止</option>
            <option value="skip">そのジョブだけスキップして続行</option>
          </select>
        </Field>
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
  hint,
  disabled,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label: string;
  hint?: string;
  disabled?: boolean;
}) {
  return (
    <label className="row" style={{ cursor: "pointer", marginBottom: 9 }}>
      <input
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span>
        {label}
        {hint && <div className="hint">{hint}</div>}
      </span>
    </label>
  );
}

function parseNums(s: string): number[] {
  return s
    .split(",")
    .map((x) => Number(x.trim()))
    .filter((n) => Number.isFinite(n) && n >= 0);
}
