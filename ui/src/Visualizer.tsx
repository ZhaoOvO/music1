import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Activity, AudioLines, Sun } from "lucide-react";
import { usePreference } from "./preferences";
import type { PlayerStatus } from "./types";

export function Visualizer({ player }: { player: PlayerStatus }) {
  const [graph, setGraph] = usePreference("visualizer.graph", 0, 0, 2);
  const [glow, setGlow] = usePreference("visualizer.glow", 0);
  const [error, setError] = useState("");
  const canvas = useRef<HTMLCanvasElement>(null);
  const light = useRef<HTMLDivElement>(null);
  const enabled = !player.direct && !!(graph || glow);
  useEffect(() => {
    const node = canvas.current;
    const bg = light.current;
    const ctx = node?.getContext("2d");
    setError("");
    if (!enabled || !player.playing || !player.active_source) return;
    let timer = 0, stopped = false, pending = false;
    let level = 0;
    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    const draw = async () => {
      if (stopped || document.hidden || pending) return;
      pending = true;
      try {
        const frame = await invoke<[number, number[]] | null>("visualizer_frame", { mode: graph });
        if (stopped || document.hidden) return;
        const values = frame?.[1] ?? [];
        if (ctx && node) {
          const width = Math.round(node.clientWidth * devicePixelRatio);
          const height = Math.round(node.clientHeight * devicePixelRatio);
          if (node.width !== width) node.width = width;
          if (node.height !== height) node.height = height;
          ctx.clearRect(0, 0, width, height);
          ctx.fillStyle = ctx.strokeStyle = getComputedStyle(node).color;
          if (graph === 1 && values.length) {
            const step = width / values.length;
            for (let i = 0; i < values.length; i++) {
              const h = Math.max(1, values[i] * height / 255);
              ctx.fillRect((i + 0.17) * step, height - h, step * 0.66, h);
            }
          } else if (graph === 2 && values.length) {
            ctx.beginPath();
            ctx.lineWidth = 1.6 * devicePixelRatio;
            ctx.lineJoin = "round";
            values.forEach((v, i) => ctx.lineTo(i * width / (values.length - 1), (255 - v) * height / 255));
            ctx.stroke();
          }
        }
        if (bg) {
          level = level * 0.78 + Math.min(1, (frame?.[0] ?? 0) * 4) * 0.22;
          bg.style.opacity = String(0.06 + level * 0.16);
          if (!reduced.matches) bg.style.transform = `scale(${1 + level * 0.3})`;
        }
        timer = window.setTimeout(draw, reduced.matches ? 100 : 34);
      } catch (e) { if (!stopped) setError(`可视化暂停：${e}`); }
      finally { pending = false; }
    };
    const visibility = () => { window.clearTimeout(timer); if (!document.hidden) void draw(); };
    document.addEventListener("visibilitychange", visibility);
    void draw();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", visibility);
      if (ctx && node) ctx.clearRect(0, 0, node.width, node.height);
      if (bg) { bg.style.opacity = ""; bg.style.transform = ""; }
    };
  }, [graph, glow, enabled, player.playing, player.active_source, player.current_track?.id]);

  if (player.direct) return <span className="visual-tools view-sub">直通输出 · 不采集音频</span>;
  return <>
    <div className="visual-tools" role="group" aria-label="音乐可视化">
      <button aria-pressed={graph === 1} onClick={() => setGraph(graph === 1 ? 0 : 1)}><AudioLines size={15} />频谱</button>
      <button aria-pressed={graph === 2} onClick={() => setGraph(graph === 2 ? 0 : 2)}><Activity size={15} />波形</button>
      <button aria-pressed={!!glow} onClick={() => setGlow(1 - glow)}><Sun size={15} />动态背景</button>
    </div>
    {!!glow && <div aria-hidden className="visual-light" ref={light} />}
    {!!graph && <canvas className="visual-graph" aria-label={graph === 1 ? "实时频谱" : "音频波形"} ref={canvas} />}
    {error && <div role="alert" className="lyrics-float">{error}</div>}
  </>;
}
