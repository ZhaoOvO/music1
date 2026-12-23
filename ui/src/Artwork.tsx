import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { Disc3, Download, ImagePlus, Loader2, RotateCcw, Search, X } from "lucide-react";
import { keyOf } from "./library";
import { SOURCE_LABELS, type Track } from "./types";
import "./artwork.css";

type Candidate = Pick<Track, "title" | "album" | "artist" | "source"> & { url: string; full: string };
type Choice = Candidate | { file: File; url: string };

export function Artwork({ track }: { track?: Track | null }) {
  const [open, setOpen] = useState("");
  const key = track ? keyOf(track) : "";
  useEffect(() => { setOpen(""); }, [key]);
  if (!track) return null;
  return <>
    <button type="button" className="artwork-edit" title="管理封面" aria-label="管理封面" aria-haspopup="dialog"
      onClick={() => setOpen(key)}><ImagePlus size={17} /></button>
    {open === key && createPortal(<Picker track={track} dismiss={() => setOpen("")} />, document.body)}
  </>;
}

function Picker({ track, dismiss }: { track: Track; dismiss: () => void }) {
  const key = keyOf(track);
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState([track.title, track.artist === "未知歌手" ? "" : track.artist].join(" ").trim().slice(0, 160));
  const [results, setResults] = useState<Candidate[]>();
  const [choice, select] = useState<Choice>();
  const [busy, setBusy] = useState("");
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [loaded, setLoaded] = useState("");
  const [failed, setFailed] = useState<string[]>([]);
  const [size, setSize] = useState("");
  const local = choice && "file" in choice ? choice : undefined;
  const match = choice && "full" in choice ? choice : undefined;
  const src = choice?.url || track.cover_url;
  const preview = match && !failed.includes(match.full) ? match.full : src;
  const unavailable = !!preview && failed.includes(preview);
  const saving = !!busy && busy !== "正在搜索封面…";
  const ready = !!preview && loaded === preview && !unavailable;

  useLayoutEffect(() => { dialog.current?.showModal(); }, []);
  useEffect(() => () => { if (local) URL.revokeObjectURL(local.url); }, [local]);

  function choose(next?: Choice) {
    select(next);
    setNotice("");
    setFailed([]);
    setError("");
  }

  async function run(label: string, action: () => Promise<void>) {
    setBusy(label);
    setError("");
    setNotice("");
    try { await action(); }
    catch (e) { setError(String(e)); }
    finally { setBusy(""); }
  }

  function search() {
    if (busy || !query.trim()) return;
    run("正在搜索封面…", async () => {
      setResults(undefined);
      const hits = await invoke<Candidate[]>("search_artwork", { query });
      setResults(hits);
      choose(hits[0]);
    });
  }

  function save(restore = false) {
    run(restore ? "正在恢复自动封面…" : "正在保存封面…", async () => {
      if (local && !restore) {
        await invoke("import_artwork", await local.file.arrayBuffer(), { headers: { "x-track-key": encodeURIComponent(key) } });
      } else {
        await invoke("choose_artwork", { key, url: restore ? null : match?.url });
      }
      dialog.current?.close();
    });
  }

  function download() {
    run("正在下载封面…", async () => {
      const path = await invoke<string>("download_artwork", { key, url: match?.url ?? null });
      setNotice(`已保存至 ${path.replace(/^\\\\\?\\/, "")}`);
    });
  }

  return <dialog className="playlist-picker artwork-picker" aria-labelledby="artwork-title" ref={dialog}
    onClose={dismiss} onKeyDown={e => e.stopPropagation()} onCancel={e => { if (saving) e.preventDefault(); }}>
    <div className="menu-heading">
      <strong className="truncate" id="artwork-title">管理封面 · {track.title}</strong>
      <button className="icon-btn" aria-label="关闭" disabled={saving} onClick={() => dialog.current?.close()}><X size={17} /></button>
    </div>
    <form className="form-row" onSubmit={e => { e.preventDefault(); search(); }}>
      <input aria-label="搜索封面" placeholder="输入歌名、歌手或专辑名" maxLength={160} value={query} disabled={!!busy}
        onChange={e => setQuery(e.target.value)} />
      <button className="qq-btn" type="submit" disabled={!!busy || !query.trim()}><Search size={15} />在线搜索</button>
    </form>
    <div className="artwork-body">
      <div className="artwork-preview">
        {preview && !unavailable ? <img key={preview} alt={choice ? "待选封面" : "当前封面"} src={preview} referrerPolicy="no-referrer"
          onLoad={e => {
            setLoaded(preview);
            setSize(`${e.currentTarget.naturalWidth} × ${e.currentTarget.naturalHeight}`);
          }} onError={() => setFailed(old => [...old, preview])} /> : <Disc3 size={58} strokeWidth={1.4} />}
      </div>
      {results?.length ? <div className="artwork-results" aria-label="封面搜索结果">
        {results.map(hit => <button type="button" key={hit.full} className="artwork-hit" disabled={!!busy}
          aria-pressed={match?.full === hit.full} onClick={() => choose(hit)}
          title={`${hit.album || hit.title} · ${hit.artist} · ${SOURCE_LABELS[hit.source]}`}>
          <span className="artwork-thumb"><Disc3 size={24} /><img src={hit.url} alt="" referrerPolicy="no-referrer" loading="lazy"
            onError={e => { e.currentTarget.hidden = true; }} /></span>
          <span className="truncate">{hit.album || hit.title}</span>
          <small className="truncate">{hit.artist} · {SOURCE_LABELS[hit.source]}</small>
        </button>)}
      </div> : <div className="artwork-info">
        <strong className="truncate">{local?.file.name || track.album || track.title}</strong>
        <p className="view-sub truncate">{track.artist}</p>
        <p>{results ? "没有匹配的封面，试试其他关键词。" : "可以在线搜索专辑封面，也可以从电脑中选择图片。"}</p>
        <p className="view-sub">支持 JPG、PNG、WebP 和 GIF，不超过 16 MB。更换封面不会修改原音频文件。</p>
      </div>}
    </div>
    <div className="artwork-caption">
      <span className="truncate">{unavailable ? "图片无法加载，请选择其他封面" : !preview ? "暂无封面" :
        match ? `${match.album || match.title} · ${match.artist} · ${SOURCE_LABELS[match.source]}` : local?.file.name || "当前封面"}</span>
      {ready && <span className="tabular">{size}</span>}
      {choice && <button className="link-btn" disabled={!!busy} onClick={() => choose()}>查看当前封面</button>}
    </div>
    {(notice || error || busy) && <div className="artwork-notice" role={error ? "alert" : "status"}>
      {busy && <Loader2 className="spin" size={14} />}{busy || error || notice}
    </div>}
    <div className="button-row artwork-actions">
      <input ref={input} type="file" hidden accept="image/jpeg,image/png,image/webp,image/gif" onChange={e => {
        const file = e.currentTarget.files?.[0];
        e.currentTarget.value = "";
        if (!file) return;
        if (!file.size || file.size > 16 * 1024 * 1024) {
          setError(file.size ? "请选择不超过 16 MB 的图片" : "图片文件为空，请重新选择");
          return;
        }
        choose({ file, url: URL.createObjectURL(file) });
      }} />
      <button className="link-btn" disabled={!!busy} onClick={() => input.current?.click()}><ImagePlus size={15} />本地图片</button>
      <button className="link-btn" disabled={!!busy} onClick={() => save(true)}><RotateCcw size={14} />恢复自动封面</button>
      <button className="qq-btn" title="保存到设置中的下载目录，未设置时使用系统下载文件夹" disabled={!!busy || !ready || !!local}
        onClick={download}><Download size={15} />下载封面</button>
      <button className="qq-btn primary" disabled={!!busy || !choice || !ready} onClick={() => save()}>设为封面</button>
    </div>
  </dialog>;
}
