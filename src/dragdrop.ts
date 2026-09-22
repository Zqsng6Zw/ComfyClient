// Tauri のネイティブ Drag & Drop をフィールド単位に振り分ける。
//
// ブラウザの HTML5 D&D と違い、Tauri は絶対パスの配列を渡してくれる (SPEC §5.3)。
// ただしイベントはウィンドウ単位で飛んでくるだけなので、座標から対象要素を
// 自前で引き当てる必要がある。

import { getCurrentWebview } from "@tauri-apps/api/webview";

type DropHandler = (paths: string[]) => void;

const targets = new Map<HTMLElement, DropHandler>();
let overEl: HTMLElement | null = null;
let started = false;

export function registerDropTarget(el: HTMLElement, handler: DropHandler): () => void {
  targets.set(el, handler);
  void start();
  return () => {
    targets.delete(el);
    if (overEl === el) setOver(null);
  };
}

function setOver(el: HTMLElement | null) {
  if (overEl === el) return;
  overEl?.classList.remove("over");
  overEl = el;
  overEl?.classList.add("over");
}

/**
 * Tauri が渡す座標は物理ピクセル。CSS ピクセルに直してから
 * elementFromPoint で引き当て、登録済みの祖先まで遡る。
 */
function findTarget(position: { x: number; y: number }): HTMLElement | null {
  const dpr = window.devicePixelRatio || 1;
  let node = document.elementFromPoint(position.x / dpr, position.y / dpr);
  while (node) {
    if (node instanceof HTMLElement && targets.has(node)) return node;
    node = node.parentElement;
  }
  return null;
}

async function start() {
  if (started) return;
  started = true;
  try {
    await getCurrentWebview().onDragDropEvent((event) => {
      const p = event.payload;
      if (p.type === "over") {
        setOver(findTarget(p.position));
      } else if (p.type === "drop") {
        const el = findTarget(p.position);
        setOver(null);
        if (el) targets.get(el)?.(p.paths);
      } else {
        setOver(null);
      }
    });
  } catch {
    // ブラウザで vite dev を直接開いた場合など。D&D なしで動作させる。
    started = false;
  }
}
