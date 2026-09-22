import {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useState,
  type ReactNode,
} from "react";

type Level = "info" | "success" | "warn" | "error";

/** トーストに添える操作。「元に戻す」のような取り消し手段に使う。 */
export interface ToastAction {
  label: string;
  run: () => void | Promise<void>;
}

interface Toast {
  id: number;
  level: Level;
  message: string;
  action?: ToastAction;
}

interface Api {
  push: (level: Level, message: string, action?: ToastAction) => void;
  info: (m: string) => void;
  success: (m: string) => void;
  warn: (m: string) => void;
  error: (m: string) => void;
  /** 取り消し可能な操作の通知。読んで押すだけの時間を確保するため長めに出す。 */
  undoable: (message: string, undo: () => void | Promise<void>) => void;
}

const Ctx = createContext<Api | null>(null);

export function useToast(): Api {
  const api = useContext(Ctx);
  if (!api) throw new Error("ToastProvider の外で useToast を呼び出しました");
  return api;
}

let seq = 0;

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<Toast[]>([]);

  const dismiss = useCallback((id: number) => {
    setToasts((t) => t.filter((x) => x.id !== id));
  }, []);

  const push = useCallback(
    (level: Level, message: string, action?: ToastAction) => {
      const id = ++seq;
      setToasts((t) => [...t, { id, level, message, action }]);
      // エラーと取り消し可能な通知は、読んで操作する時間が要るので長めに出す
      const ms = action ? 12000 : level === "error" ? 9000 : 4000;
      window.setTimeout(() => dismiss(id), ms);
    },
    [dismiss],
  );

  const api = useMemo<Api>(
    () => ({
      push,
      info: (m) => push("info", m),
      success: (m) => push("success", m),
      warn: (m) => push("warn", m),
      error: (m) => push("error", m),
      undoable: (m, undo) => push("info", m, { label: "元に戻す", run: undo }),
    }),
    [push],
  );

  return (
    <Ctx.Provider value={api}>
      {children}
      <div className="toast-stack">
        {toasts.map((t) => (
          <div
            key={t.id}
            className={`toast ${t.level}`}
            // 操作つきトーストは誤って閉じないよう、本文クリックでは消さない
            onClick={t.action ? undefined : () => dismiss(t.id)}
          >
            <span>{t.message}</span>
            {t.action && (
              <div className="toast-actions">
                <button
                  className="primary"
                  onClick={() => {
                    dismiss(t.id);
                    void t.action!.run();
                  }}
                >
                  {t.action.label}
                </button>
                <button className="ghost" onClick={() => dismiss(t.id)}>
                  閉じる
                </button>
              </div>
            )}
          </div>
        ))}
      </div>
    </Ctx.Provider>
  );
}
