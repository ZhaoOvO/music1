import { Fragment, useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowUp, ChevronRight, Folder, FolderOpen, FolderSync, Pause, Play, RefreshCw } from "lucide-react";
import { api } from "./api";
import { keyOf } from "./library";
import { LoadMore } from "./TrackList";
import type { Track } from "./types";
import "./cloud.css";

interface FolderPage {
  path: string;
  folders: string[];
  tracks: Track[];
  has_more: boolean;
}

interface Scan {
  state: "idle" | "running" | "paused" | "failed" | "done";
  count: number;
  folders: number;
  path: string;
  error: string | null;
}

type Action = "start" | "pause" | "resume" | "restart" | "status";
const scanLabels = { idle: "尚未扫描", running: "后台扫描中", paused: "扫描已暂停", failed: "扫描失败", done: "扫描完成" };
const nameOf = (path: string) => path.slice(path.lastIndexOf("/") + 1) || "音乐目录";

function ScanBar({ changed, reload }: { changed: () => void; reload: () => void }) {
  const [scan, setScan] = useState<Scan>();
  const [action, setAction] = useState<Action | null>("start");
  const [error, setError] = useState("");

  useEffect(() => {
    if (!action && (error || scan?.state !== "running")) return;
    let active = true;
    const timer = window.setTimeout(async () => {
      try {
        const result = await invoke<Scan>("alist_scan", { action: action ?? "status" });
        if (!active) return;
        if (action === "restart") reload();
        setScan(result);
        setError("");
      } catch (e) {
        if (active) setError(String(e));
      } finally {
        if (active) setAction(null);
      }
    }, action ? 0 : 4000);
    return () => { active = false; window.clearTimeout(timer); };
  }, [action, scan, error]);

  useEffect(() => {
    if (scan?.state === "paused") changed();
  }, [scan]);

  const state = scan?.state;
  return <div className="cloud-scan">
    <div className="button-row">
      <FolderSync size={16} aria-hidden />
      <span role="status">{state ? scanLabels[state] : error ? "扫描状态未知" : "正在读取扫描进度…"}</span>
      {scan && <span className="tabular">{scan.count.toLocaleString()} 首歌曲 · {scan.folders.toLocaleString()} 个文件夹</span>}
      <span className="truncate" title={scan?.path}>{state !== "done" && scan?.path && nameOf(scan.path)}</span>
      {error ? <button className="link-btn" disabled={!!action} onClick={() => setAction(scan ? "status" : "start")}>重试</button> : <>
        {state === "running" && <button className="link-btn" disabled={!!action} onClick={() => setAction("pause")}><Pause size={14} />暂停扫描</button>}
        {(state === "idle" || state === "paused" || state === "failed") && <button className="link-btn" disabled={!!action} onClick={() => setAction(state === "idle" ? "start" : "resume")}>
          <Play size={14} />{state === "idle" ? "开始扫描" : state === "failed" ? "重试扫描" : "继续扫描"}
        </button>}
        {(state === "done" || state === "paused" || state === "failed") && <button className="link-btn" disabled={!!action} onClick={() => {
          if (state === "done" || window.confirm("重新扫描将从音乐根目录开始，放弃当前扫描进度。继续吗？")) setAction("restart");
        }}><RefreshCw size={14} />重新扫描</button>}
      </>}
    </div>
    {(error || scan?.error) && <p role="alert">{error ? `无法更新扫描状态：${error}` : scan?.error}</p>}
  </div>;
}

type RenderTracks = (tracks: Track[], loadPage?: () => void, filter?: {
  query: string; change: (text: string) => void; pending: boolean;
}) => React.ReactNode;

export function IndexedLibrary({ render, revision }: { render: RenderTracks; revision: number }) {
  const [query, setQuery] = useState("");
  const [offset, setOffset] = useState(0);
  const [loaded, setLoaded] = useState<{ tracks: Track[]; offset: number; more: boolean }>();
  const [error, setError] = useState("");
  const loading = !error && loaded?.offset !== offset;
  useEffect(() => { change(query); }, [revision]);

  useEffect(() => {
    if (!loading) return;
    let active = true;
    const timer = window.setTimeout(async () => {
      try {
        const page = await api.searchAlistLibrary(query, offset);
        if (!active) return;
        setLoaded(prev => {
          // Scanning can insert songs before the current offset between two reads.
          const seen = new Set(prev?.tracks.map(keyOf));
          const tracks = prev ? prev.tracks.concat(page.filter(t => !seen.has(keyOf(t)))) : page;
          return { tracks, offset, more: page.length === 100 };
        });
      } catch (e) {
        if (active) setError(String(e));
      }
    }, query && !offset ? 200 : 0);
    return () => { active = false; window.clearTimeout(timer); };
  }, [query, offset, loading, revision]);

  function change(text: string) {
    setQuery(text);
    setOffset(0);
    setLoaded(undefined);
    setError("");
  }
  return <>
    {render(loaded?.tracks ?? [], loaded?.more && !loading && !error ? () => setOffset(offset + 100) : undefined,
      { query, change, pending: loading || !!error })}
    {error ? <div className="list-next" role="alert">{error}<button className="qq-btn" onClick={() => setError("")}>重试</button></div> :
      loading && <div className="list-next" role="status">正在读取曲库…</div>}
  </>;
}

export function CloudBrowser({ render, changed }: { render: RenderTracks; changed: () => void }) {
  const [root, setRoot] = useState<string>();
  const [revision, setRevision] = useState(0);
  const [trail, setTrail] = useState<string[]>([]);
  const section = useRef<HTMLElement>(null);
  const crumbs = useRef<HTMLDivElement>(null);
  const path = trail.at(-1) ?? "";

  useLayoutEffect(() => {
    if (crumbs.current) crumbs.current.scrollLeft = crumbs.current.scrollWidth;
    section.current?.closest(".stage-scroll")?.scrollTo(0, 0);
  }, [path]);

  return <section className="cloud-browser" ref={section} aria-label="网盘目录">
    {root !== undefined && <ScanBar changed={changed} reload={() => setRevision(n => n + 1)} />}
    <nav className="button-row cloud-nav" aria-label="网盘路径">
      <button className="icon-btn" title="返回上级目录" aria-label="返回上级目录" disabled={!trail.length} onClick={() => setTrail(trail.slice(0, -1))}><ArrowUp size={17} /></button>
      <div className="cloud-crumbs" ref={crumbs}>
        {[root ?? "", ...trail].map((dir, i) => <Fragment key={dir}>
          {i > 0 && <ChevronRight size={14} aria-hidden />}
          {i === trail.length ? <strong className="truncate" title={dir} aria-current="page">{nameOf(dir)}</strong> :
            <button className="truncate" title={dir} onClick={() => setTrail(trail.slice(0, i))}>{nameOf(dir)}</button>}
        </Fragment>)}
      </div>
    </nav>
    <Directory key={`${revision}:${path}`} path={path} rootLoaded={setRoot} open={dir => setTrail([...trail, dir])} render={render} />
  </section>;
}

function Directory({ path, rootLoaded, open, render }: {
  path: string; rootLoaded: (path: string) => void; open: (path: string) => void; render: RenderTracks;
}) {
  const [page, setPage] = useState(1);
  const [loaded, setLoaded] = useState<FolderPage & { page: number }>();
  const [error, setError] = useState("");
  const loading = !error && loaded?.page !== page;

  useEffect(() => {
    if (!loading) return;
    let active = true;
    const timer = window.setTimeout(async () => {
      try {
        const result = await invoke<FolderPage>("browse_alist", { path, page });
        if (!active) return;
        if (!path && page === 1) rootLoaded(result.path);
        setLoaded(prev => ({
          ...result, page,
          folders: prev && result.folders.length ? prev.folders.concat(result.folders) : prev?.folders ?? result.folders,
          tracks: prev && result.tracks.length ? prev.tracks.concat(result.tracks) : prev?.tracks ?? result.tracks,
        }));
      } catch (e) {
        if (active) setError(String(e));
      }
    }, 0);
    return () => { active = false; window.clearTimeout(timer); };
  }, [path, page, loading, rootLoaded]);

  const loadPage = loaded?.has_more && !loading && !error ? () => setPage(page + 1) : undefined;
  return <>
    {!!loaded?.folders.length && <div className="cloud-folders">
      {loaded.folders.map(dir => <button key={dir} className="mini-song-card" title={dir} onClick={() => open(dir)}>
        <Folder size={18} aria-hidden /><span className="truncate">{nameOf(dir)}</span>
      </button>)}
    </div>}
    {loaded?.tracks.length ? render(loaded.tracks, loadPage) : loadPage && <LoadMore next={loadPage} />}
    {error ? <div className="list-next" role="alert">
      <span>{loaded ? "下一页加载失败" : "无法打开目录"}：{error}</span>
      <button className="qq-btn" onClick={() => setError("")}>重试</button>
    </div> : loading ? <div className="list-next" role="status">{loaded ? "正在加载下一页…" : "正在读取网盘目录…"}</div> :
      !loaded?.has_more && !loaded?.folders.length && !loaded?.tracks.length && <div className="empty-placeholder" role="status"><FolderOpen size={26} />此目录下没有子文件夹或支持的音频文件。</div>}
  </>;
}
