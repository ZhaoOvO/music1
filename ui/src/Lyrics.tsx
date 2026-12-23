import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ButtonHTMLAttributes } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { availableMonitors, currentMonitor, getCurrentWindow, monitorFromPoint, PhysicalPosition, PhysicalSize, Window as TauriWindow } from "@tauri-apps/api/window";
import {
  ChevronDown, ChevronLeft, ChevronRight, Copy, Disc3, FileUp, GripHorizontal, Languages, Loader2,
  Lock, LockOpen, Minus, MonitorPlay, Pause, Play, Plus, RotateCcw, Settings, SkipBack, SkipForward, X,
} from "lucide-react";
import { columns, layouts, type LyricClock, LyricColors, LyricStyleSettings, TimedText, useHighlight, Verse } from "./LyricStyle";
import { heights, lyricBounds, widths } from "./lyricBounds";
import { api } from "./api";
import { activeLyric, lyricAnchor, lyricPosition, lyricWords, parseLyrics, seekSeconds, verseRange } from "./lyricTiming";
import { LyricTools } from "./LyricTools";
import { Visualizer } from "./Visualizer";
import { Artwork } from "./Artwork";
import type { LyricLine } from "./lyricTiming";
import { lyricChannel as channel, profile, usePreference } from "./preferences";
import { nativeMenu } from "./ContextMenu";
import { SOURCE_LABELS, type PlayerStatus } from "./types";
import "./lyrics.css";

export const DESKTOP_LABEL = "desktop-lyrics";
const empty: LyricLine[] = [];

interface LyricResult {
  key: string;
  lines: LyricLine[];
  translated: boolean;
  imported?: boolean;
  error?: string;
}

export interface Lyrics extends LyricResult {
  message: string;
  retry: () => void;
}

type DesktopSheet = Omit<Lyrics, "retry"> & { title: string; duration: number; queued: boolean };

export function useLyrics(player: PlayerStatus): Lyrics {
  const track = player.current_track;
  const key = track ? `${track.source}:${track.id}` : "";
  const [attempt, retry] = useState(0);
  const [result, setResult] = useState<LyricResult | null>(null);

  useEffect(() => {
    setResult(null);
    if (!track) return;
    let stale = false;
    api.getLyrics(track).then(([bundle, imported]) => {
      if (stale) return;
      const lines = parseLyrics(bundle);
      setResult({ key, lines, imported, translated: lines.some(line => line.translation) });
    }).catch(error => {
      if (!stale) setResult({ key, lines: empty, translated: false, error: String(error) });
    });
    return () => { stale = true; };
  }, [key, player.active_source, attempt]);

  const current = result?.key === key ? result : null;
  const lines = current?.lines ?? empty;
  const message = !track ? "未在播放" : !current ? "正在加载歌词…" : current.error ? "歌词加载失败"
    : !lines.length ? "暂无同步歌词" : "";
  const sheet = { key, lines, message, translated: current?.translated ?? false, imported: current?.imported, error: current?.error };
  const [visible] = usePreference("lyrics.visible", 0);
  const queued = !!player.queue.length;
  const duration = player.duration_sec;
  useEffect(() => {
    if (!visible || !channel) return;
     const send = () => channel?.postMessage({ ...sheet, title: track ? [track.title, track.artist].filter(Boolean).join(" · ") : "Music1", duration, queued } satisfies DesktopSheet);
    const receive = (e: MessageEvent) => {
      if (e.data === "ready") send();
      if (e.data === "retry") retry(n => n + 1);
      if (e.data.error) window.dispatchEvent(new CustomEvent("preference-error", { detail: e.data.error }));
    };
    channel.addEventListener("message", receive);
    send();
     return () => channel?.removeEventListener("message", receive);
  }, [visible, key, current, queued, duration]);
  return { ...sheet, retry: () => retry(n => n + 1) };
}

function Tool({ title, ...props }: ButtonHTMLAttributes<HTMLButtonElement> & { title: string }) {
  return <button type="button" className="icon-btn" title={title} aria-label={title} {...props} />;
}

export function useLyricClock({ lines, key }: Pick<Lyrics, "lines" | "key">, desktop = false, previewAdvance?: number) {
  const [savedAdvance, setAdvance] = usePreference(`lyrics.advance.${key}`, 0, -10000, 10000);
  const advance = previewAdvance ?? savedAdvance;
  const [active, setActive] = useState(-1);
  const [playing, setPlaying] = useState(false);
  const clock = useMemo<LyricClock>(() => ({ ms: 0, listeners: new Set() }), []);
  useLayoutEffect(() => {
    if (!lines.length) setActive(-1);
    if (!isTauri() || (!lines.length && !desktop)) return;
    let frame = 0, timer = 0, revision = 0;
    let index: number | undefined;
    let anchor: ReturnType<typeof lyricAnchor> | undefined;
    function tick(now: number) {
      if (!anchor || !lines.length) return;
      clock.ms = lyricPosition(anchor, now, advance);
      if (index === undefined || lines[index + 1]?.ms <= clock.ms || lines[index]?.ms > clock.ms) {
        index = activeLyric(lines, clock.ms / 1000, 0);
        setActive(index);
      }
      for (const paint of clock.listeners) paint(clock.ms);
      if (anchor.advancing && now - anchor.at < 160) frame = requestAnimationFrame(tick);
    }
    function stop() {
      revision++;
      window.clearTimeout(timer);
      cancelAnimationFrame(frame);
    }
    async function sample() {
      const id = revision;
      const start = performance.now();
      let delay = 500;
      try {
        const [seconds, running, advancing] = await api.lyricClock();
        if (id !== revision) return;
        const now = performance.now();
        anchor = lyricAnchor(anchor, seconds, advancing, (start + now) / 2);
        setPlaying(running);
        cancelAnimationFrame(frame);
        tick(now);
        if (running && lines.length) delay = 80;
      } catch (error) {
        if (id !== revision) return;
        window.dispatchEvent(new CustomEvent("preference-error", { detail: `歌词同步失败：${error}` }));
      }
      timer = window.setTimeout(sample, delay);
    }
    function sync() {
      stop();
      anchor = undefined;
      if (!document.hidden) void sample();
    }
    const subscription = listen("lyric-sync", sync);
    document.addEventListener("visibilitychange", sync);
    sync();
    return () => {
      stop();
      document.removeEventListener("visibilitychange", sync);
      subscription.then(off => off());
    };
  }, [lines, key, clock, advance, desktop]);
  return { active, clock, advance, setAdvance, playing };
}

function useLyricDisplay(lyrics: Lyrics, timing: ReturnType<typeof useLyricClock>, desktop = false, vertical = false) {
  const min = desktop ? 20 : 16;
  const max = desktop ? 46 : 32;
  const [size, setSize] = usePreference(vertical ? "lyrics.vSize" : desktop ? "lyrics.size" : "lyrics.stageSize", vertical ? 26 : desktop ? 34 : 20, min, max);
  const highlight = useHighlight(vertical);
  const [mode, setMode] = usePreference(vertical ? "lyrics.vPreview" : "lyrics.preview", vertical ? 3 : 1, 0, layouts.length - 1);
  const [translation, setTranslation] = usePreference("lyrics.translation", 1, 0, 1);
  const { active, clock, advance, setAdvance } = timing;
  const translate = Boolean(translation && lyrics.translated);
  const offset = `${advance > 0 ? "+" : ""}${advance % 100 ? `${advance}ms` : `${(advance / 1000).toFixed(1)}s`}`;
  const controls = (
    <div className="lyrics-tools">
      <Tool title="缩小字号" disabled={size <= min} onClick={() => setSize(Math.max(min, size - 2))}>A−</Tool>
      <Tool title="放大字号" disabled={size >= max} onClick={() => setSize(Math.min(max, size + 2))}>A+</Tool>
      <LyricColors vertical={vertical} />
      <Tool title={!lyrics.translated ? "暂无译文" : translate && (!desktop || mode < 2) ? "隐藏译文" : "显示译文"}
        disabled={!lyrics.translated} aria-pressed={translate && (!desktop || mode < 2)} onClick={() => {
          if (desktop && mode >= 2) { setMode(1); setTranslation(1); }
          else setTranslation(translation ? 0 : 1);
        }}>
        <Languages size={17} />
      </Tool>
      <Tool title="歌词延后 0.5 秒" disabled={!lyrics.lines.length || advance <= -10000}
        onClick={e => setAdvance(Math.max(-10000, advance - (e.shiftKey ? 100 : 500)))}><Minus size={15} /></Tool>
      <Tool className="icon-btn lyrics-offset" title={advance ? `重置手动校时（当前 ${offset}）` : "已自动校时，按住 Shift 点击加减可微调 0.1 秒"}
        disabled={!advance} onClick={() => setAdvance(0)}>{advance ? offset : "自动"}</Tool>
      <Tool title="歌词提前 0.5 秒" disabled={!lyrics.lines.length || advance >= 10000}
        onClick={e => setAdvance(Math.min(10000, advance + (e.shiftKey ? 100 : 500)))}><Plus size={15} /></Tool>
    </div>
  );
  const style = { "--lyrics-highlight": highlight.stage } as React.CSSProperties;
  return { active, clock, translate, advance, size, style, controls, mode, setMode };
}

function LyricMessage({ lyrics }: { lyrics: Lyrics }) {
  return <div className="lyrics-message" role="status">
    {lyrics.message}
    {lyrics.key && !lyrics.lines.length && lyrics.message !== "正在加载歌词…" && <button title={lyrics.error} onClick={lyrics.retry}>重试</button>}
  </div>;
}

export const LyricList = memo(function LyricList({ lines, active, clock, duration, translate, advance, size, pick, first, range }: {
  lines: LyricLine[]; active: number; clock: LyricClock; duration: number; translate: boolean; advance: number; size: number;
  pick?: (index: number) => void; first?: number; range?: [number, number];
}) {
  const [karaoke] = usePreference("lyrics.karaoke", 1);
  const words = useMemo(() => karaoke && lines[active] && lyricWords(lines[active], lines[active + 1]?.ms, duration),
    [karaoke, lines, active, duration]);
  const current = useRef<HTMLButtonElement>(null);
  const [browsing, setBrowsing] = useState(false);
  const [error, setError] = useState("");
  useLayoutEffect(() => {
    if (!browsing && !pick) current.current?.scrollIntoView({ block: "center" });
  }, [active, translate, browsing, lines, size, !!pick]);

  async function seek(line: LyricLine) {
    setError("");
    try {
      await api.playerControl("seek", seekSeconds(line, advance));
      setBrowsing(false);
    } catch (err) {
      setError(String(err));
    }
  }

  return <div className="lyrics-viewport">
    <div className="lyrics-lines" style={{ fontSize: size }} onWheel={() => setBrowsing(true)} onTouchMove={() => setBrowsing(true)}>
      {lines.map((line, i) => <button key={line.ms}
        ref={i === Math.max(0, active) ? current : null}
        aria-current={active === i ? "true" : undefined}
        aria-label={active !== i ? undefined : translate && line.translation ? `${line.text} ${line.translation}` : line.text}
        data-selected={first === i || (range && seekSeconds(line, advance) >= range[0] && seekSeconds(line, advance) < range[1]) || undefined}
        onClick={() => { if (pick) { pick(i); setBrowsing(false); } else void seek(line); }}>
        {active === i && words ? <TimedText clock={clock} words={words} text={line.text} /> : line.text}
        {translate && line.translation && <span className="lyric-translation">{line.translation}</span>}
      </button>)}
    </div>
    {error && <div role="alert" className="lyrics-float">跳转失败：{error}</div>}
    {pick && <span role="status" className="lyrics-float range-instruction">{first === undefined ? "选择起始句" : "选择结束句，点同一句可单句循环"}</span>}
    {browsing && !pick && !error && <button className="lyrics-float" onClick={() => setBrowsing(false)}>回到当前歌词</button>}
  </div>;
});

export function LyricsStage({ player, lyrics, onClose, loop }: {
  player: PlayerStatus; lyrics: Lyrics; onClose: () => void; loop: (range: [number, number] | null) => void;
}) {
  const track = player.current_track;
  const timing = useLyricClock(lyrics);
  const [selecting, setSelecting] = useState(false);
  const [first, setFirst] = useState<number>();
  useEffect(() => { setFirst(undefined); setSelecting(false); }, [lyrics.lines, player.loop_range]);
  const { active, clock, translate, advance, size, style, controls } = useLyricDisplay(lyrics, timing);
  const file = useRef<HTMLInputElement>(null);
  const [notice, setNotice] = useState("");
  async function bind(input?: File) {
    try {
      if (input && input.size > 1024 * 1024) throw new Error("歌词不能超过 1 MB");
      const lrc = input ? new TextDecoder("utf-8", { fatal: true }).decode(await input.arrayBuffer()) : "";
      if (input && !parseLyrics({ lrc, trans_lrc: null, roma_lrc: null }).length) throw new Error("未找到时间标签，请选择 UTF-8 纯文本同步歌词");
      await api.bindLyrics(lyrics.key, lrc);
      lyrics.retry();
      setNotice(input ? "已为这首歌保存歌词" : "已恢复自动匹配");
    } catch (e) { setNotice(e instanceof TypeError ? "请使用 UTF-8 编码的歌词" : String(e)); }
  }
  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(""), 3500);
    return () => window.clearTimeout(timer);
  }, [notice]);
  useEffect(() => {
    const escape = (event: KeyboardEvent) => { if (event.key === "Escape" && !document.querySelector("dialog[open]")) onClose(); };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [onClose]);

  return <section className="lyrics-stage" aria-label="同步歌词" style={style}>
    <Visualizer player={player} />
    <div className="lyrics-stage-bar">
      <button className="verse-repeat" disabled={!player.active_source || !player.duration_sec || !lyrics.lines.length || player.loading}
        aria-pressed={selecting || !!player.loop_range} onClick={() => {
          if (player.loop_range) loop(null);
          else { setFirst(undefined); setSelecting(!selecting); }
        }}>{player.loop_range ? "取消循环" : selecting ? "取消选句" : "选句循环"}</button>
      {controls}
      <Tool title="收起歌词" onClick={onClose}><ChevronDown size={20} /></Tool>
    </div>
    <div className="lyrics-album">
      <div className="lyrics-art">
        <Disc3 size={62} strokeWidth={1.5} />
        {track?.cover_url && <img key={track.cover_url} alt="" src={track.cover_url} referrerPolicy="no-referrer"
          onError={event => { event.currentTarget.hidden = true; }} />}
        <Artwork track={track} />
      </div>
      <h2 title={track?.title}>{track?.title || "Music1"}</h2>
      <div title={track?.artist}>{track?.artist}</div>
      {player.active_source && <span className="gold-badge">{SOURCE_LABELS[player.active_source] || player.active_source}</span>}
      {track && <div className="lyric-actions">
        <LyricTools key={lyrics.key} player={player} lyrics={lyrics} advance={advance} setAdvance={timing.setAdvance} />
        <input hidden type="file" accept=".lrc,.yrc,.krc,.qrc,.txt" ref={file} onChange={e => {
          const chosen = e.target.files?.[0];
          if (chosen) bind(chosen);
          e.target.value = "";
        }} />
        <button className="link-btn" title="支持 UTF-8 纯文本 LRC、YRC、KRC 和 QRC" onClick={() => file.current?.click()}><FileUp size={14} />导入歌词</button>
        {lyrics.imported && <button className="link-btn" onClick={() => bind()}><RotateCcw size={14} />恢复匹配</button>}
        <button className="link-btn" disabled={!lyrics.lines.length} onClick={() =>
          navigator.clipboard.writeText(lyrics.lines.map(l => translate && l.translation ? `${l.text}\n${l.translation}` : l.text).join("\n"))
            .then(() => setNotice("已复制歌词")).catch(e => setNotice(String(e)))}><Copy size={14} />复制歌词</button>
      </div>}
      {notice && <div role="status" className="view-sub">{notice}</div>}
    </div>
    {lyrics.message ? <LyricMessage lyrics={lyrics} /> :
      <LyricList key={lyrics.key} lines={lyrics.lines} active={active} clock={clock} duration={player.duration_sec}
        translate={translate} advance={advance} size={size} range={player.loop_range} first={first}
        pick={!selecting ? undefined : index => {
          if (first === undefined) { setFirst(index); return; }
          loop(verseRange(lyrics.lines, first, index, advance, player.duration_sec));
          setFirst(undefined);
          setSelecting(false);
        }} />}
  </section>;
}

const unsetPosition = -1_000_000;

function useDesktopLayout() {
  const [vertical, orient] = usePreference("lyrics.vertical", 0);
  const [length] = usePreference(vertical ? "lyrics.height" : "lyrics.width", 1, 0, (vertical ? heights : widths).length - 1);
  const [screen] = usePreference("lyrics.monitor", 0, 0, 100);
  const [cover] = usePreference("lyrics.overTaskbar", 0);
  const prefix = vertical ? "lyrics.portrait" : "lyrics.desktop";
  return { vertical: !!vertical, orient, length: (vertical ? heights : widths)[length], screen, cover, prefix };
}

function useDesktopPosition(trackMoves: boolean, prefix: string) {
  const [, setX] = usePreference(`${prefix}X`, unsetPosition, unsetPosition, 1_000_000);
  const [, setY] = usePreference(`${prefix}Y`, unsetPosition, unsetPosition, 1_000_000);
  useEffect(() => {
    if (!trackMoves) return;
    let pending: PhysicalPosition | undefined;
    let timer: number;
    const save = () => {
      if (!pending) return;
      if (profile.prefs.options[`${prefix}X`] !== pending.x) setX(pending.x);
      if (profile.prefs.options[`${prefix}Y`] !== pending.y) setY(pending.y);
      pending = undefined;
    };
    const subscription = getCurrentWindow().onMoved(({ payload }) => {
      pending = payload;
      window.clearTimeout(timer);
      timer = window.setTimeout(save, 200);
    }).catch(error => console.error("无法监听桌面歌词位置", error));
    return () => {
      subscription.then(unlisten => { if (unlisten) unlisten(); });
      window.clearTimeout(timer);
      save();
    };
  }, [trackMoves, prefix]);
}

async function desktopBounds({ prefix, screen, cover, vertical, length }: ReturnType<typeof useDesktopLayout>, reset = false) {
  const { [`${prefix}X`]: x, [`${prefix}Y`]: y } = profile.prefs.options;
  const saved = !reset && Number.isInteger(x) && Number.isInteger(y) && x !== unsetPosition && y !== unsetPosition
    ? await monitorFromPoint(x, y) : null;
  const selected = screen ? (await availableMonitors())[screen - 1] : null;
  const monitor = selected ?? saved ?? await currentMonitor();
  if (!monitor) throw new Error("无法定位当前屏幕");
  const same = saved && saved.position.x === monitor.position.x && saved.position.y === monitor.position.y;
  return lyricBounds(cover ? monitor : monitor.workArea, monitor.scaleFactor, vertical, length, same ? { x, y } : undefined);
}

async function positionDesktop(win: TauriWindow, rect: ReturnType<typeof lyricBounds>) {
  await win.setPosition(new PhysicalPosition(rect.x, rect.y));
  await win.setSize(new PhysicalSize(rect.width, rect.height));
}

export function DesktopLyricsButton({ onError }: { onError: (message: string) => void }) {
  const [visible, show] = usePreference("lyrics.visible", 0);
  const [locked, lock] = usePreference("lyrics.locked", 0);
  const unlock = visible && locked;
  return <Tool className={`icon-btn${visible ? " active" : ""}`} title={unlock ? "解锁桌面歌词" : visible ? "隐藏桌面歌词" : "开启桌面歌词"}
    aria-pressed={!!visible} onClick={() => {
      if (!isTauri()) return onError("请在 Music1 桌面客户端中开启桌面歌词");
      if (unlock) lock(0); else show(visible ? 0 : 1);
    }}>{unlock ? <LockOpen size={17} /> : <MonitorPlay size={17} />}</Tool>;
}

export function DesktopLyricsSettings({ onError }: { onError: (message: string) => void }) {
  const [visible, show] = usePreference("lyrics.visible", 0);
  const [locked, lock] = usePreference("lyrics.locked", 0);
  const layout = useDesktopLayout();
  async function reset() {
    try {
      const rect = await desktopBounds(layout, true);
      if (visible) {
        const win = await TauriWindow.getByLabel(DESKTOP_LABEL);
        if (!win) throw new Error("未找到桌面歌词窗口");
        await positionDesktop(win, rect);
      }
      await api.setPreference(`${layout.prefix}X`, rect.x);
      await api.setPreference(`${layout.prefix}Y`, rect.y);
    } catch (e) { onError(String(e)); }
  }
  return <div className="local-settings">
    <div className="button-row lyric-window-actions">
      <div className="result-kind" role="group" aria-label="歌词方向">
        <button className="qq-btn" aria-pressed={!layout.vertical} onClick={() => layout.orient(0)}>横排</button>
        <button className="qq-btn" aria-pressed={layout.vertical} onClick={() => layout.orient(1)}>竖排</button>
      </div>
      <button className="qq-btn primary" onClick={() => show(visible ? 0 : 1)}><MonitorPlay size={16} />{visible ? "隐藏桌面歌词" : "开启桌面歌词"}</button>
      <button className="qq-btn" onClick={() => lock(locked ? 0 : 1)}>{locked ? <LockOpen size={15} /> : <Lock size={15} />}{locked ? "解锁桌面歌词" : "锁定并穿透鼠标"}</button>
      <button className="link-btn" onClick={reset}><RotateCcw size={14} />重置位置</button>
      <button className="link-btn" onClick={() => {
        if (window.confirm("恢复横排和竖排的默认样式？保留窗口位置和每首歌的校时。")) api.resetLyricStyle().catch(e => onError(String(e)));
      }}>恢复默认样式</button>
    </div>
    <p className="view-sub">锁定后，鼠标移入歌词可点「解锁」，也可从播放栏或托盘解锁。横排和竖排分别记住位置、字号、配色和排版。</p>
    <LyricStyleSettings vertical={layout.vertical} />
  </div>;
}

function DesktopContent({ sheet, timing, error, setError }: {
  sheet: DesktopSheet; timing: ReturnType<typeof useLyricClock>; error: string; setError: (s: string) => void;
}) {
  const { playing } = timing;
  const [busy, setBusy] = useState(false);
  const [, lock] = usePreference("lyrics.locked", 0);
  const [, show] = usePreference("lyrics.visible", 0);
  const [vertical, orient] = usePreference("lyrics.vertical", 0);
  const choices = vertical ? columns : layouts;
  const lyrics = { ...sheet, retry: () => channel?.postMessage("retry") };
  const { active, clock, advance, controls, mode, setMode } = useLyricDisplay(lyrics, timing, true, !!vertical);
  const line = sheet.lines[active];
  async function control(action: string, value?: number) {
    setBusy(true);
    setError("");
    try { await api.playerControl(action, value); }
    catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }
  const jump = (i: number) => control("seek", seekSeconds(sheet.lines[i], advance));
  return <>
    <div className="desktop-tools">
      <span data-tauri-drag-region title="拖动桌面歌词"><GripHorizontal size={18} /></span>
      <Tool title="上一首" disabled={busy || !sheet.queued} onClick={() => control("prev")}><SkipBack size={16} /></Tool>
      <Tool title={playing ? "暂停" : "播放"} disabled={busy || !sheet.key} onClick={() => control("toggle")}>
        {busy ? <Loader2 className="spin" size={18} /> : playing ? <Pause size={18} /> : <Play size={18} />}
      </Tool>
      <Tool title="下一首" disabled={busy || !sheet.queued} onClick={() => control("next")}><SkipForward size={16} /></Tool>
      <Tool title="上一句" disabled={busy || active < 1} onClick={() => jump(active - 1)}><ChevronLeft size={17} /></Tool>
      <Tool title="下一句" disabled={busy || !sheet.lines[active + 1]} onClick={() => jump(active + 1)}><ChevronRight size={17} /></Tool>
      {controls}
      <Tool title={vertical ? "切换为横排" : "切换为竖排"} onClick={() => orient(vertical ? 0 : 1)}>{vertical ? "横" : "竖"}</Tool>
      <Tool className="icon-btn verse-mode" title={`切换显示模式：${choices[mode]}`} onClick={() => setMode((mode + 1) % choices.length)}>{choices[mode]}</Tool>
      {sheet.key && !sheet.lines.length && sheet.message !== "正在加载歌词…"
        ? <Tool title="重新匹配歌词" onClick={lyrics.retry}><RotateCcw size={15} /></Tool>
        : <Tool title="复制当前歌词" disabled={!line} onClick={() => navigator.clipboard.writeText(line.text).catch(e => setError(String(e)))}><Copy size={15} /></Tool>}
      <Tool title="桌面歌词设置" onClick={() => api.showMain(true).catch(e => setError(String(e)))}><Settings size={16} /></Tool>
      <Tool title="锁定桌面歌词并穿透鼠标" onClick={() => lock(1)}><Lock size={16} /></Tool>
      <Tool title="隐藏桌面歌词" onClick={() => show(0)}><X size={17} /></Tool>
    </div>
    <Verse vertical={!!vertical} lines={sheet.lines} active={active} clock={clock} duration={sheet.duration}
      title={sheet.title} message={error || sheet.message} />
  </>;
}

export function DesktopLyrics() {
  const [visible, show] = usePreference("lyrics.visible", 0);
  const [locked, lock] = usePreference("lyrics.locked", 0);
  const [top] = usePreference("lyrics.onTop", 1);
  const layout = useDesktopLayout();
  const [quickUnlock] = usePreference("lyrics.quickUnlock", 1);
  const [hidePaused] = usePreference("lyrics.hidePaused", 0);
  const [hideEmpty] = usePreference("lyrics.hideEmpty", 0);
  const [sheet, setSheet] = useState<DesktopSheet>();
  const timing = useLyricClock(sheet ?? { key: "", lines: empty }, !!visible);
  const [error, setError] = useState("");
  const win = getCurrentWindow();
  useDesktopPosition(!!visible, layout.prefix);
  const hidden = !error && ((hidePaused && !timing.playing) || (hideEmpty && !sheet?.lines.length));
  useEffect(() => {
    if (!visible || !channel) {
      win.hide().catch(e => setError(String(e)));
      setSheet(undefined);
      return;
    }
    const receive = (e: MessageEvent<DesktopSheet>) => setSheet(e.data);
    channel.addEventListener("message", receive);
    channel.postMessage("ready");
    return () => channel?.removeEventListener("message", receive);
  }, [visible]);
  useEffect(() => {
    if (!visible) return;
    let stopped = false;
    desktopBounds(layout).then(async rect => {
      if (stopped) return;
      await positionDesktop(win, rect);
      if (!stopped) await win.show();
    }).catch(e => {
      if (!stopped) { channel?.postMessage({ error: `无法打开桌面歌词：${e}` }); show(0); }
    });
    return () => { stopped = true; };
  }, [visible, layout.vertical, layout.length, layout.screen, layout.cover]);
  useEffect(() => {
    const active = visible && !hidden && locked && quickUnlock;
    api.watchLyricUnlock(active ? layout.vertical : null).catch(e => channel?.postMessage({ error: `无法启用快捷解锁：${e}` }));
  }, [visible, hidden, locked, quickUnlock, layout.vertical]);
  useEffect(() => {
    win.setAlwaysOnTop(!!top).catch(e => setError(String(e)));
  }, [top]);
  useEffect(() => {
    win.setIgnoreCursorEvents(!!(locked || hidden)).catch(e => {
      if (locked) lock(0);
      setError(`无法设置鼠标穿透：${e}`);
    });
  }, [locked, hidden]);
  useEffect(() => {
    const failed = (e: Event) => setError((e as CustomEvent).detail);
    window.addEventListener("preference-error", failed);
    return () => window.removeEventListener("preference-error", failed);
  }, []);
  useEffect(() => {
    if (!error) return;
    const timeout = window.setTimeout(() => setError(""), 4000);
    return () => window.clearTimeout(timeout);
  }, [error]);
  if (!visible || hidden) return null;
  return <div className={`desktop-lyrics${layout.vertical ? " portrait" : ""}${locked ? " locked" : ""}`}
    onContextMenu={e => nativeMenu(e, [
      { text: layout.vertical ? "切换为横排" : "切换为竖排", action: () => layout.orient(layout.vertical ? 0 : 1) },
      { text: "锁定并穿透鼠标", action: () => lock(1) },
      { text: "桌面歌词设置", action: () => api.showMain(true).catch(e => setError(String(e))) },
      { text: "隐藏桌面歌词", action: () => show(0) },
    ]).catch(e => setError(String(e)))}>
    {sheet ? <DesktopContent sheet={sheet} timing={timing} error={error} setError={setError} /> :
      <div className="desktop-tools" data-tauri-drag-region>{error || "正在同步播放状态…"}<Tool title="隐藏桌面歌词" onClick={() => show(0)}><X size={17} /></Tool></div>}
  </div>;
}
