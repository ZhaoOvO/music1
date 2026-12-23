import { useEffect, useRef, useState } from "react";
import { Loader2, RefreshCw, X } from "lucide-react";
import { api } from "./api";
import { keyOf } from "./library";
import { supportsDownload, type CachedEntry, type Track } from "./types";

type Job = { track: Track; alternatives: Track[]; error?: string };

export function useDownloads(setCache: (items: CachedEntry[]) => void, flash: (text: string, error?: boolean) => void) {
  const [jobs, setJobs] = useState<Job[]>([]);
  const active = useRef<Job | null>(null);
  const next = jobs.find(job => !job.error);
  useEffect(() => {
    if (!next || active.current) return;
    active.current = next;
    const title = `《${next.track.title}》`;
    function refresh() {
      api.listOfflineCache().then(setCache).catch(e => flash(String(e), true));
    }
    api.downloadTrack(next.track, next.alternatives).then(() => {
      active.current = null;
      setJobs(list => list.filter(j => j !== next));
      flash(`已离线保存${title}`);
      refresh();
    }, err => {
      active.current = null;
      const message = String(err);
      // Audio is already committed. Retrying a missing sidecar would duplicate the export.
      if (message.startsWith("extras:")) {
        setJobs(list => list.filter(j => j !== next));
        flash(`已另存${title}，${message.slice(7)}`, true);
        refresh();
        return;
      }
      const exported = message.startsWith("export:");
      if (exported) refresh();
      const error = exported ? `已离线保存，另存失败：${message.slice(7)}` : message;
      setJobs(list => list.map(j => j === next ? { ...j, error } : j));
      flash(`${title}${exported ? "已离线保存，但另存失败" : "下载失败"}，前往下载管理查看`, true);
    });
  }, [next]);

  function enqueue(tracks: Track[], alternatives: Record<string, Track[]>) {
    const keys = new Set(jobs.map(j => keyOf(j.track)));
    const added: Job[] = [];
    for (const track of tracks) {
      const key = keyOf(track);
      if (!supportsDownload(track.source) || keys.has(key)) continue;
      keys.add(key);
      added.push({ track, alternatives: alternatives[key] || [] });
    }
    if (!added.length) { flash("歌曲已在本地或下载任务中"); return; }
    setJobs(list => list.concat(added));
    flash(`已加入 ${added.length} 首，前往下载管理查看`);
  }

  async function remove(track: Track) {
    if (!window.confirm(`删除《${track.title}》的离线文件？歌单、原始文件和另存的副本不受影响。`)) return;
    try {
      await api.deleteDownload(keyOf(track));
      setCache(await api.listOfflineCache());
      flash("离线文件已删除");
    } catch (e) { flash(String(e), true); }
  }

  const tasks = jobs.length > 0 && <section className="download-tasks" aria-label="下载任务">
    <div className="section-title-row"><h2>下载任务 · {jobs.length}</h2>
      {jobs.some(j => j.error) && <button className="link-btn" onClick={() => setJobs(list => list.filter(j => !j.error))}>清除失败记录</button>}
    </div>
    {jobs.map(job => <div key={keyOf(job.track)} className="button-row">
      <span className="truncate">{job.track.title} · {job.track.artist}</span>
      {job === next ? <><Loader2 className="spin" size={15} />正在下载</> : <>
        {job.error ? <><span className="task-error">{job.error}</span>
          <button title="重试下载" className="icon-btn" onClick={() => setJobs(list => [...list.filter(j => j !== job), { ...job, error: undefined }])}><RefreshCw size={15} /></button></> : "等待下载"}
        <button title="移除任务" className="icon-btn" onClick={() => setJobs(list => list.filter(j => j !== job))}><X size={15} /></button>
      </>}
    </div>)}
  </section>;
  return { tasks, enqueue, remove, pending: jobs.filter(j => !j.error).length };
}
