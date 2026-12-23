import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { availableMonitors } from "@tauri-apps/api/window";
import { isTauri } from "./api";
import { heights, widths } from "./lyricBounds";
import { Check } from "lucide-react";
import { usePreference } from "./preferences";
import { Option } from "./LocalSettings";
import { lyricRows, lyricWords, sungPosition, type LyricLine, type SungWord } from "./lyricTiming";

const highlights = [
  ["暖金", "var(--amber)", "#ffb978"], ["薄荷绿", "var(--jade)", "#62d99f"],
  ["天蓝", "var(--sky)", "#86ceff"], ["玫瑰粉", "var(--heart-red)", "#ff7291"],
];
const fonts = ["var(--font-sans)", '"Microsoft YaHei", sans-serif', '"SimHei", sans-serif', '"KaiTi", serif', '"SimSun", serif'];
export const layouts = ["原文与译文", "双行预告", "单行", "双行交替", "罗马音"];
export const columns = ["原文与译文", "双列预告", "单列", "双列交替", "罗马音"];
const hex = (value: number) => `#${value.toString(16).padStart(6, "0")}`;

export function useHighlight(vertical = false) {
  const [index, select] = usePreference(vertical ? "lyrics.vHighlight" : "lyrics.highlight", vertical ? highlights.length : 0, 0, highlights.length);
  const [custom, setCustom] = usePreference(vertical ? "lyrics.vColor" : "lyrics.color", vertical ? 0xffea70 : 0xffdb62, 0, 0xffffff);
  return { index, select, custom: hex(custom), setCustom, stage: highlights[index]?.[1] ?? hex(custom), desktop: highlights[index]?.[2] ?? hex(custom) };
}

export function LyricColors({ custom = false, vertical = false }: { custom?: boolean; vertical?: boolean }) {
  const color = useHighlight(vertical);
  return <div className="lyrics-colors" role="group" aria-label="歌词高亮颜色">
    {highlights.map(([name, value], i) => (
      <button className="icon-btn" key={name} title={`歌词高亮：${name}`} aria-pressed={color.index === i} onClick={() => color.select(i)}>
        <span style={{ backgroundColor: value }}>{color.index === i && <Check size={13} strokeWidth={3} />}</span>
      </button>
    ))}
    {custom && <><button className="link-btn" aria-pressed={color.index === highlights.length} onClick={() => color.select(highlights.length)}>自定义</button>
      <input type="color" aria-label="自定义高亮颜色" value={color.custom} onChange={e => {
        color.setCustom(parseInt(e.target.value.slice(1), 16));
        if (color.index !== highlights.length) color.select(highlights.length);
      }} /></>}
  </div>;
}

function useBaseColor(vertical: boolean) {
  return usePreference(vertical ? "lyrics.vBaseColor" : "lyrics.baseColor", vertical ? 0x70bcff : 0xffffff, 0, 0xffffff);
}

function useVerseStyle(vertical: boolean) {
  const [font] = usePreference("lyrics.font", 0, 0, fonts.length - 1);
  const [bold] = usePreference("lyrics.bold", vertical ? 0 : 1);
  const [italic] = usePreference("lyrics.italic", 0);
  const [outline] = usePreference("lyrics.outline", vertical ? 2 : 3, 0, 6);
  const [shadow] = usePreference("lyrics.shadow", 1);
  const [opacity] = usePreference("lyrics.opacity", 100, 20, 100);
  const [backdrop] = usePreference("lyrics.backdrop", 0, 0, 100);
  const [align] = usePreference(vertical ? "lyrics.vAlign" : "lyrics.align", vertical ? 3 : 1, 0, 3);
  const [base] = useBaseColor(vertical);
  const [edge] = usePreference("lyrics.edgeColor", 0x141317, 0, 0xffffff);
  const color = useHighlight(vertical);
  return {
    fontFamily: fonts[font], fontWeight: bold ? 700 : 400, fontStyle: italic ? "italic" : "normal",
    "--verse-align": ["start", "center", "end", "start"][align],
    "--verse-second": align === 3 ? "end" : "var(--verse-align)", opacity: opacity / 100,
    WebkitTextStroke: `${outline}px ${hex(edge)}`, textShadow: !shadow ? "none" : vertical ? "0 2px 3px #0009" : "0 2px 4px #000d",
    backgroundColor: `rgb(12 12 16 / ${backdrop}%)`, "--lyrics-highlight": color.desktop, "--unsung": hex(base),
  } as CSSProperties;
}

export interface LyricClock {
  ms: number;
  listeners: Set<(ms: number) => void>;
}

export function TimedText({ clock, words, text, vertical, highlight = true }: {
  clock: LyricClock; words: SungWord[]; text: string; vertical?: boolean; highlight?: boolean;
}) {
  const inner = useRef<HTMLSpanElement>(null);
  const column = useMemo(() => vertical && highlight ? words.map(w => w.text).join("") : undefined, [vertical, highlight, words]);
  useLayoutEffect(() => {
    const span = inner.current!;
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
    let previous = -1, length = 0, viewport = 0;
    let offsets: number[] | undefined;
    function paint(ms: number) {
      const position = sungPosition(words, ms);
      const current = reduced.matches && !vertical ? Math.ceil(position) : position;
      if (previous === current) return;
      if (highlight && !vertical) {
        // Touch only the changed range, including when seeking backwards.
        const first = previous < 0 ? 0 : Math.floor(Math.min(previous, current));
        const end = previous < 0 ? words.length : Math.ceil(Math.max(previous, current));
        for (let i = first; i < end; i++) {
          const word = span.children[i] as HTMLElement;
          word.style.setProperty("--sung", `${Math.max(0, Math.min(1, current - i)) * 100}%`);
        }
      }
      if (length > viewport || (vertical && highlight)) {
        const index = Math.floor(current);
        const cursor = offsets && index < words.length
          ? offsets[index] + (offsets[index + 1] - offsets[index]) * (current - index)
          : length * current / words.length;
        if (vertical && highlight) span.style.setProperty("--sung", `${cursor}px`);
        if (length > viewport) {
          const follow = reduced.matches && offsets ? offsets[index] : cursor;
          const shift = Math.max(0, Math.min(length - viewport, follow - viewport / 2));
          span.style.transform = `translate${vertical ? "Y" : "X"}(${-shift}px)`;
        }
      }
      previous = current;
    }
    let observer: ResizeObserver | undefined;
    if (vertical !== undefined) {
      const box = span.parentElement!;
      const measure = () => {
        length = vertical ? span.offsetHeight : span.offsetWidth;
        viewport = vertical ? box.clientHeight : box.clientWidth;
        span.style.transform = "";
        if (vertical && highlight) {
          // Measure the shaped line, not isolated letters: preserve kerning across timing tags.
          const node = span.firstChild!;
          const range = document.createRange();
          const top = span.getBoundingClientRect().top;
          let start = 0;
          offsets = words.map(word => {
            range.setStart(node, start);
            start += word.text.length;
            range.setEnd(node, start);
            return range.getBoundingClientRect().top - top;
          });
          offsets.push(range.getBoundingClientRect().bottom - top);
        } else if (length > viewport && highlight) {
          offsets = Array.from(span.children, child => (child as HTMLElement).offsetLeft);
          offsets.push(length);
        }
        previous = -1;
        paint(clock.ms);
      };
      observer = new ResizeObserver(measure);
      observer.observe(box);
      observer.observe(span);
    }
    paint(clock.ms);
    clock.listeners.add(paint);
    return () => {
      clock.listeners.delete(paint);
      observer?.disconnect();
      if (vertical && highlight) span.style.removeProperty("--sung");
    };
  }, [clock, words, vertical, highlight]);
  if (vertical) {
    const label = column ?? text;
    return <span className="lyric-run" data-column={label} ref={inner}>{label}</span>;
  }
  return <span className="lyric-run" ref={inner}>
    {highlight ? words.map((word, i) => <span className="lyric-word" key={i}>{word.text}<span aria-hidden="true">{word.text}</span></span>) : text}
  </span>;
}

export const Verse = memo(function Verse({ lines, active, clock, duration, title, message, vertical }: {
  lines: LyricLine[]; active: number; clock: LyricClock; duration: number; title: string; message?: string; vertical: boolean;
}) {
  const [size] = usePreference(vertical ? "lyrics.vSize" : "lyrics.size", vertical ? 26 : 34, 20, 46);
  const [mode] = usePreference(vertical ? "lyrics.vPreview" : "lyrics.preview", vertical ? 3 : 1, 0, layouts.length - 1);
  const [translate] = usePreference("lyrics.translation", 1);
  const style = useVerseStyle(vertical);
  const { line, secondary, reverse } = lyricRows(lines, active, mode, !!translate);
  const [karaoke] = usePreference("lyrics.karaoke", 1);
  const next = lines[active + 1];
  const words = useMemo(() => line && lyricWords(line, next?.ms, duration), [line, next, duration]);
  const double = mode === 3 && !message;
  return <div data-tauri-drag-region className={`desktop-verse${vertical ? " vertical" : ""}${reverse ? " reverse" : ""}`} style={style}>
    <div className="verse-line" style={{ fontSize: size }}>
      {words ? <TimedText clock={clock} words={words} text={line.text} vertical={vertical} highlight={!!karaoke} /> : <span>{title}</span>}
    </div>
    {(message || secondary || double) && <div className="verse-line" style={{ fontSize: double ? size : Math.round(size * 0.69) }}>
      {words && secondary && secondary !== next?.text && !message
        ? <TimedText clock={clock} words={words} text={secondary} vertical={vertical} highlight={false} />
        : <span data-column={vertical && !message ? secondary : undefined}>{message || secondary}</span>}
    </div>}
  </div>;
});

function Choice({ name, label, choices, initial = 0 }: { name: string; label: string; choices: string[]; initial?: number }) {
  const [value, set] = usePreference(`lyrics.${name}`, initial, 0, choices.length - 1);
  return <label className="form-row">{label}<select value={value} onChange={e => set(Number(e.target.value))}>
    {choices.map((choice, i) => <option key={choice} value={i}>{choice}</option>)}
  </select></label>;
}

function Slider({ name, label, min, max, initial, unit = "px" }: { name: string; label: string; min: number; max: number; initial: number; unit?: string }) {
  const [value, set] = usePreference(`lyrics.${name}`, initial, min, max);
  const [drag, setDrag] = useState<number>();
  return <label className="lyric-slider">{label}
    <input type="range" min={min} max={max} value={drag ?? value} onChange={e => {
      if (e.target.matches(":active")) setDrag(Number(e.target.value)); else set(Number(e.target.value));
    }} onPointerUp={e => { set(Number(e.currentTarget.value)); setDrag(undefined); }} onPointerCancel={() => setDrag(undefined)} />
    <span className="tabular">{drag ?? value} {unit}</span>
  </label>;
}

const sample = [{ ms: 0, text: "沿着海岸线，听风穿过夏天", translation: "Along the coast, I hear the wind pass through summer", romanization: "Yán zhe hǎi àn xiàn, tīng fēng chuān guò xià tiān" }, { ms: 5000, text: "月光照亮回家的路" }];

const columnSample = [{ ms: 0, text: "沿着海岸线", translation: "Along the coast", romanization: "Yán zhe hǎi àn xiàn" }, { ms: 5000, text: "晚风吹过夏天" }];

const previewClock: LyricClock = { ms: 2200, listeners: new Set() };

export function LyricStyleSettings({ vertical }: { vertical: boolean }) {
  const [base, setBase] = useBaseColor(vertical);
  const [edge, setEdge] = usePreference("lyrics.edgeColor", 0x141317, 0, 0xffffff);
  const [screens, setScreens] = useState<string[]>([]);
  const [screenError, setScreenError] = useState("");
  useEffect(() => {
    if (!isTauri()) return;
    const refresh = () => availableMonitors().then(items => {
      setScreens(items.map(({ size }, i) => `显示器 ${i + 1} · ${size.width} × ${size.height}`));
      setScreenError("");
    }).catch(e => setScreenError(`读取显示器失败：${e}`));
    refresh();
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, []);
  return <>
    <div className={`verse-editor${vertical ? " portrait" : ""}`}>
      <div className="verse-preview" aria-label="歌词样式预览">
        <Verse vertical={vertical} lines={vertical ? columnSample : sample} active={0} clock={previewClock} duration={10} title="Music1" />
      </div>
      <div>
        <div className="lyric-choices">
          <Choice name={vertical ? "vPreview" : "preview"} label="显示模式" choices={vertical ? columns : layouts} initial={vertical ? 3 : 1} />
          <Choice name={vertical ? "vAlign" : "align"} label="对齐方式" choices={vertical ? ["靠上", "居中", "靠下", "上下分离"] : ["靠左", "居中", "靠右", "左右分离"]} initial={vertical ? 3 : 1} />
          <Choice name="font" label="字体" choices={["跟随界面", "微软雅黑", "黑体", "楷体", "宋体"]} />
          <Choice name={vertical ? "height" : "width"} label={vertical ? "窗口高度" : "窗口宽度"} choices={(vertical ? heights : widths).map(w => `${w} px`)} initial={1} />
        </div>
        <p className="view-sub">{vertical ? "竖排从右往左读。双列交替时，右列从上方开始，左列接唱。" : "双行交替时，上下两行轮流高亮。"}预告模式优先显示译文，没有译文时显示下一句。</p>
        <div className="lyric-grid">
          <Slider name={vertical ? "vSize" : "size"} label="字号" initial={vertical ? 26 : 34} min={20} max={46} />
          <Slider name="outline" label="描边" initial={vertical ? 2 : 3} min={0} max={6} />
          <Slider name="opacity" label="不透明度" initial={100} min={20} max={100} unit="%" />
          <Slider name="backdrop" label="底色浓度" initial={0} min={0} max={100} unit="%" />
        </div>
      </div>
    </div>
    <div className="verse-colors"><span>已唱</span><LyricColors custom vertical={vertical} />
      <label>未唱与副行<input type="color" value={hex(base)} onChange={e => setBase(parseInt(e.target.value.slice(1), 16))} /></label>
      <label>描边颜色<input type="color" value={hex(edge)} onChange={e => setEdge(parseInt(e.target.value.slice(1), 16))} /></label>
    </div>
    <div className="lyric-grid">
      <Choice name="monitor" label="显示位置" choices={["自动 · 记住拖动位置", ...screens]} />
      <Choice name="startup" label="启动 Music1 时" choices={["保持上次状态", "自动打开歌词", "不打开歌词"]} />
    </div>
    {screenError && <p role="alert">{screenError}</p>}
    <div className="lyric-grid">
      <Option name="lyrics.bold" label="粗体" initial={vertical ? 0 : 1} /><Option name="lyrics.italic" label="斜体" initial={0} />
      <Option name="lyrics.shadow" label="文字阴影" /><Option name="lyrics.translation" label="显示译文" />
      <Option name="lyrics.karaoke" label="卡拉 OK 高亮" description="优先跟随逐字或逐词时间。只有逐行时间时，按标点和节奏估算每个字的时长。" />
      <Option name="lyrics.onTop" label="始终置顶" />
      <Option name="lyrics.overTaskbar" label="允许覆盖任务栏" description="定位和调整大小时可使用整个屏幕。" initial={0} />
      <Option name="lyrics.quickUnlock" label="悬停显示解锁按钮" description="锁定后，只有解锁按钮会拦截点击。" />
      <Option name="lyrics.hidePaused" label="暂停时隐藏" initial={0} />
      <Option name="lyrics.hideEmpty" label="没有同步歌词时隐藏" initial={0} />
    </div>
  </>;
}
