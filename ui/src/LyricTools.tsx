import { useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AudioLines, Loader2, Pause, Play, RotateCcw, Search, X } from "lucide-react";
import { api } from "./api";
import { LyricList, useLyricClock, type Lyrics } from "./Lyrics";
import { fmtTime } from "./PlayerBar";
import { previews, vocalAnchors, type Candidate, type Version } from "./lyricCandidates";
import { SOURCE_LABELS, type PlayerStatus } from "./types";
import "./lyricTools.css";

interface Props {
  player: PlayerStatus;
  lyrics: Lyrics;
  advance: number;
  setAdvance: (ms: number) => void;
}

type Timing = [advance: number, matched: number[], tested: number];
const sources = ["netease", "qq", "kugou", "kuwo"];

function offset(ms: number) {
  return !ms ? "无偏移" : `${ms > 0 ? "提前" : "延后"} ${Math.abs(ms)} 毫秒`;
}

export function LyricTools(props: Props) {
  const [tool, open] = useState<"versions" | "timing">();
  const [undo, setUndo] = useState<{ from: number; to: number; key: string }>();
  const { lyrics, advance, setAdvance } = props;
  return <>
    <button className="link-btn" onClick={() => open("versions")}><Search size={14} />在线找词</button>
    <button className="link-btn" disabled={!lyrics.lines.length} onClick={() => open("timing")}><AudioLines size={14} />人声校时</button>
    {undo?.to === advance && undo.key === lyrics.key && <button className="link-btn" title={`恢复到${offset(undo.from)}`}
      onClick={() => { setAdvance(undo.from); setUndo(undefined); }}><RotateCcw size={14} />撤销校时</button>}
    {tool && <Picker {...props} timing={tool === "timing"} close={() => open(undefined)}
      apply={ms => { setUndo({ from: advance, to: ms, key: lyrics.key }); setAdvance(ms); }} />}
  </>;
}

function Picker({ player, lyrics, advance, timing, apply, close }: Props & {
  timing: boolean; apply: (ms: number) => void; close: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const track = player.current_track!;
  const [query, setQuery] = useState(() => [track.title, track.artist !== "未知歌手" && track.artist].filter(Boolean).join(" ").slice(0, 160));
  const [results, setResults] = useState<Candidate[]>([]);
  const [selection, select] = useState<Candidate>();
  const [pending, setPending] = useState(0);
  const [searched, setSearched] = useState(false);
  const [failed, setFailed] = useState<string[]>([]);
  const [estimate, setEstimate] = useState<Timing>();
  const [corrected, setCorrected] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [controlling, setControlling] = useState(false);
  const sequence = useRef(0);
  const lines = selection?.lines ?? lyrics.lines;
  const preview = estimate && corrected ? estimate[0] : advance;
  const { active, clock } = useLyricClock({ key: lyrics.key, lines }, false, preview);

  useLayoutEffect(() => {
    const sheet = dialog.current!;
    sheet.showModal();
    if (!timing) sheet.querySelector("input")?.select();
    return () => { sequence.current++; sheet.close(); };
  }, [timing]);

  useLayoutEffect(() => {
    if (timing) {
      sequence.current++;
      setEstimate(undefined);
      setPending(0);
      setError("");
    }
  }, [timing, lyrics.lines, player.active_source]);

  function search() {
    const id = ++sequence.current;
    setSearched(true);
    setResults([]);
    select(undefined);
    setError("");
    setFailed([]);
    setPending(sources.length);
    for (const source of sources) {
      invoke<Version[]>("search_lyric_versions", { source, query: query.trim() }).then(versions => {
        if (id !== sequence.current) return;
        const next = previews(source, versions);
        if (!next.length) return;
        setResults(prev => prev.concat(next));
        select(prev => prev ?? next[0]);
      }).catch(() => {
        if (id === sequence.current) setFailed(prev => [...prev, SOURCE_LABELS[source]]);
      }).finally(() => {
        if (id === sequence.current) setPending(n => n - 1);
      });
    }
  }

  async function analyze() {
    const linesMs = vocalAnchors(lines);
    if (linesMs.length < 3) return setError("可分析的独立歌词不足三句，请切换版本或手动校时。");
    const id = ++sequence.current;
    setPending(1);
    setError("");
    try {
      const result = await invoke<Timing>("estimate_vocal_timing", { key: lyrics.key, linesMs });
      if (id !== sequence.current) return;
      setEstimate(result);
      setCorrected(true);
    } catch (e) {
      if (id === sequence.current) setError(String(e));
    } finally {
      if (id === sequence.current) setPending(0);
    }
  }

  async function save() {
    if (!selection) return;
    setSaving(true);
    setError("");
    try {
      const { lrc, trans_lrc, roma_lrc } = selection.lyrics;
      await invoke("bind_lyrics", { key: lyrics.key, lrc, transLrc: trans_lrc, romaLrc: roma_lrc });
      lyrics.retry();
      close();
    } catch (e) { setError(`保存失败：${e}`); }
    finally { setSaving(false); }
  }

  async function listen(ms?: number) {
    setError("");
    setControlling(true);
    try {
      if (ms === undefined) await api.playerControl("toggle");
      else {
        const state = await api.playerControl("seek", Math.max(0, (ms - preview - 1200) / 1000));
        if (dialog.current?.open && !state.playing && !state.loading && state.current_track?.source === track.source && state.current_track.id === track.id) {
          await api.playerControl("resume");
        }
      }
    } catch (e) { setError(`试听失败：${e}`); }
    finally { setControlling(false); }
  }

  const playingBusy = controlling || player.loading;
  return <dialog className="lyric-picker" ref={dialog} aria-labelledby="lyric-picker-title"
    onKeyDown={e => e.stopPropagation()} onCancel={e => { e.preventDefault(); if (!saving) close(); }}>
    <header>
      <h3 id="lyric-picker-title">{timing ? "人声校时" : "在线找词"}</h3>
      <span className="truncate">{[track.title, track.artist].filter(Boolean).join(" · ")}</span>
      <button className="icon-btn" disabled={saving} onClick={close} aria-label="关闭"><X size={18} /></button>
    </header>
    {!timing && <form className="form-row" onSubmit={e => { e.preventDefault(); if (!pending && query.trim() && !saving) search(); }}>
      <input type="search" aria-label="歌名或歌手" placeholder="输入歌名或歌手" value={query} maxLength={160}
        onChange={e => setQuery(e.target.value)} />
      <button className="qq-btn" disabled={!!pending || !query.trim() || saving}>
        {pending ? <Loader2 size={15} className="spin" /> : <Search size={15} />}{pending ? "搜索中" : "搜索"}
      </button>
    </form>}
    <div className="lyric-compare">
      <div className="lyric-choices-pane">
        {timing ? <>
          <p>在本机分析歌词附近的人声频段，估算整首歌的时间偏移。伴奏也可能被误判，请先试听。</p>
          <p>当前：{offset(advance)}</p>
          {!estimate ? <button className="qq-btn" disabled={!!pending || player.loading} onClick={analyze}>
            {!!pending && <Loader2 className="spin" size={15} />}{pending ? "分析中" : "分析人声起点"}
          </button> : <>
            <p role="status">分析了 {estimate[2]} 句，其中 {estimate[1].length} 句偏移接近。</p>
            <button className="lyric-version" aria-pressed={!corrected} onClick={() => setCorrected(false)}>原校时 · {offset(advance)}</button>
            <button className="lyric-version" aria-pressed={corrected} onClick={() => setCorrected(true)}>建议 · {offset(estimate[0])}</button>
            <p>点击时间，从该句前约 1 秒试听。</p>
            <div className="lyric-listen">
              {estimate[1].map(ms => <button className="link-btn tabular" key={ms} disabled={playingBusy}
                onClick={() => listen(ms)}><Play size={12} />{fmtTime((ms - preview) / 1000)}</button>)}
            </div>
          </>}
        </> : <>
          <p role="status">{!searched ? "搜索网易云、QQ 音乐、酷狗和酷我，可修改关键词。"
            : pending ? `找到 ${results.length} 个版本，正在查询 ${pending} 个来源…`
            : results.length ? `找到 ${results.length} 个同步版本`
            : failed.length === sources.length ? "搜索失败，请检查网络或音源设置。" : "没有同步歌词，请换个关键词。"}</p>
          {failed.length > 0 && failed.length < sources.length && <p>{failed.join("、")} 暂不可用</p>}
          {results.map((v, i) => <button className="lyric-version" key={i} aria-pressed={selection === v} disabled={saving}
            onClick={() => select(v)}>
            <strong>{v.title}</strong>
            <span>{[v.artist, v.album].filter(Boolean).join(" · ")}</span>
            <span>{SOURCE_LABELS[v.source]}{v.duration_sec > 0 && ` · ${fmtTime(v.duration_sec)}`} · {v.detail}</span>
          </button>)}
        </>}
      </div>
      {lines.length ? <LyricList key={selection ? results.indexOf(selection) : -1} lines={lines} active={active}
        clock={clock} duration={player.duration_sec} translate advance={preview} size={17} />
        : <p className="lyrics-message">{timing ? lyrics.message : "选择版本后在这里试听"}</p>}
    </div>
    {error && <div role="alert">{error}</div>}
    <footer>
      <button className="qq-btn" disabled={playingBusy} onClick={() => listen()}>
        {player.playing ? <Pause size={15} /> : <Play size={15} />}{player.playing ? "暂停" : "播放"}
      </button>
      <span>{!selection && !timing ? "当前歌词" : "点击歌词可跳转试听"}</span>
      {timing ? <button className="qq-btn primary" disabled={!estimate || !corrected || advance === preview || player.loading}
        onClick={() => { apply(preview); close(); }}>{estimate && advance === estimate[0] ? "与当前一致" : "应用建议"}</button>
        : <button className="qq-btn primary" disabled={!selection || saving} onClick={save}>{saving ? "保存中…" : "绑定此版本"}</button>}
    </footer>
  </dialog>;
}
