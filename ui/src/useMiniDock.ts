import { useEffect, useRef, useState } from "react";
import { currentMonitor, cursorPosition, getCurrentWindow } from "@tauri-apps/api/window";
import { miniBounds, type Edge } from "./miniBounds";
import { profile, usePreference } from "./preferences";
import { placeMini } from "./useMiniPlayer";

export function useMiniDock(onError: (error: string) => void) {
  const [auto] = usePreference("miniAutoHide", 1);
  const [, saveX] = usePreference("miniX", 0, -1_000_000, 1_000_000);
  const [, saveY] = usePreference("miniY", 0, -1_000_000, 1_000_000);
  const [tab, setTab] = useState<Edge | null>(null);
  const bounds = useRef<ReturnType<typeof miniBounds>>();
  const folded = useRef(false);
  const [queue, setQueue] = useState(false);
  const compact = useRef<ReturnType<typeof miniBounds>>();
  const resizing = useRef(false);
  const timer = useRef<number>();
  const win = getCurrentWindow();

  function cancel() { window.clearTimeout(timer.current); }
  function remember({ x, y }: { x: number; y: number }) {
    if (profile.prefs.options.miniX !== x) saveX(x);
    if (profile.prefs.options.miniY !== y) saveY(y);
  }
  async function position(force: boolean, list = queue && !force) {
    const [monitor, point] = await Promise.all([currentMonitor(), win.outerPosition()]);
    if (!monitor) throw new Error("无法定位当前屏幕");
    return miniBounds(monitor.workArea, monitor.scaleFactor, point, force, list);
  }
  async function toggleQueue() {
    if (resizing.current || folded.current) return;
    cancel();
    resizing.current = true;
    try {
      if (!queue) compact.current = await position(false, false);
      const next = queue && compact.current ? compact.current : await position(false, !queue);
      await placeMini(next);
      bounds.current = next;
      setQueue(!queue);
    } catch (e) { onError(String(e)); }
    finally { resizing.current = false; }
  }
  async function collapse(force = false) {
    cancel();
    if (folded.current || resizing.current || (queue && !force)) return;
    try {
      const b = force ? await position(true) : bounds.current;
      if (!b?.edge) return;
      if (!force) {
        if (document.querySelector(":focus-visible, input:active")) return;
        const p = await cursorPosition();
        if (p.x >= b.x && p.x < b.x + b.width && p.y >= b.y && p.y < b.y + b.height) return;
      }
      bounds.current = b;
      folded.current = true;
      await placeMini(b.tab);
      setQueue(false);
      setTab(b.edge);
      if (force) remember(b);
    } catch (e) { folded.current = false; onError(String(e)); }
  }
  function schedule() {
    cancel();
    if (auto && !queue && !folded.current && bounds.current?.edge) timer.current = window.setTimeout(collapse, 1000);
  }
  async function expand() {
    if (!folded.current || !bounds.current) return;
    folded.current = false;
    try {
      await placeMini(bounds.current);
      setTab(null);
      schedule();
    } catch (e) { folded.current = true; onError(String(e)); }
  }

  useEffect(() => {
    let generation = 0;
    let settle: number;
    const snap = async (id: number, moved: boolean) => {
      try {
        const b = await position(false);
        if (generation !== id || folded.current) return;
        bounds.current = b;
        if (moved) {
          await placeMini(b);
          if (generation !== id) return;
          remember(b);
        }
        schedule();
      } catch (e) { onError(String(e)); }
    };
    const subscription = win.onMoved(({ payload }) => {
      const b = bounds.current;
      if (folded.current || resizing.current || (b?.x === payload.x && b.y === payload.y)) return;
      compact.current = undefined;
      cancel();
      bounds.current = undefined;
      window.clearTimeout(settle);
      const id = ++generation;
      settle = window.setTimeout(() => snap(id, true), 180);
    });
    if (!auto && folded.current) expand();
    else if (!folded.current) snap(generation, false);
    return () => {
      generation++;
      subscription.then(off => off());
      window.clearTimeout(settle);
      cancel();
    };
  }, [auto, queue]);
  return { tab, queue, toggleQueue, expand, collapse: () => collapse(true), schedule, cancel };
}
