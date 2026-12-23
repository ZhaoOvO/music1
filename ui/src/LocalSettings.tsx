import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { SystemSettings } from "./SystemSettings";
import { FolderOpen, Trash2, X } from "lucide-react";
import { api } from "./api";
import { profile, usePreference } from "./preferences";
import { ThemePicker } from "./Theme";
import type { AppConfig, CachedEntry } from "./types";

type Flash = (text: string, error?: boolean) => void;

export function BrowseFolder({ select, flash }: { select: (path: string) => void; flash: Flash }) {
  return <button type="button" className="qq-btn" onClick={async () => {
    try {
      const path = await api.chooseFolder();
      if (path) select(path);
    } catch (e) { flash(String(e), true); }
  }}><FolderOpen size={15} />浏览</button>;
}

export function Option({ name, label, description, initial = 1 }: { name: string; label: string; description?: string; initial?: number }) {
  const [value, set] = usePreference(name, initial);
  return <label className="setting-line">
    <span>{label}{description && <span className="view-sub">{description}</span>}</span>
    <input type="checkbox" role="switch" checked={!!value} onChange={e => set(Number(e.target.checked))} />
  </label>;
}

export function GeneralSettings({ blocked, unblock, flash }: { blocked: string[]; unblock: (name: string) => void; flash: Flash }) {
  const [remember] = usePreference("rememberQueue", 1);
  return <div className="local-settings">
    <h2>界面主题</h2>
    <ThemePicker />
    <h2>播放与窗口</h2>
    <SystemSettings flash={flash} />
    <Option name="rememberQueue" label="记住播放队列和进度" description="下次启动时恢复上次退出时的播放位置。" />
    {!!remember && <Option name="autoPlay" label="启动时自动播放" initial={0} description="自动续播上次的歌曲。关闭后仅恢复队列，不出声。" />}
    <Option name="miniAutoHide" label="小窗贴边后自动收起" description="拖动封面靠近屏幕边缘，移开鼠标后收起，移回把手展开。" />
    <Option name="exitOnClose" label="关闭主窗口时退出 Music1" initial={0} description="小窗打开时只隐藏主窗口。关闭小窗会恢复主窗口。" />
    <Option name="softwareRendering" label="禁用硬件加速" initial={0} description="遇到画面闪烁或黑屏时可尝试开启。完全退出并重新启动后生效，可能增加 CPU 占用。" />
    <h2>记录与推荐</h2>
    <Option name="recordRecent" label="记录最近播放" description="最多保留 100 首，关闭不会删除已有记录。" />
    <Option name="recordSearches" label="保存搜索历史" />
    <div className="setting-line"><span>不推荐的歌手<span className="view-sub">在歌手页选择“不再推荐”，只影响每日推荐和私人电台。</span></span><span>{blocked.length} 位</span></div>
    {blocked.map(artist => <div key={artist} className="setting-line"><span className="truncate">{artist}</span>
      <button className="link-btn" onClick={() => unblock(artist)}><X size={14} />恢复推荐</button></div>)}
  </div>;
}

interface Props {
  config: AppConfig;
  entries: CachedEntry[];
  saved: (cache_dir: string, max_cache_gb: number) => void;
  refresh: (entries: CachedEntry[]) => void;
  flash: Flash;
}

export function StorageSettings({ config, entries, saved, refresh, flash }: Props) {
  const [dir, setDir] = useState(config.cache_dir);
  const [automatic, setAutomatic] = useState(config.max_cache_gb === 0);
  const [limit, setLimit] = useState(String(config.max_cache_gb || 15));
  const budget = automatic ? 0 : Number(limit);
  const [busy, setBusy] = useState(false);
  const disposable = entries.filter(entry => !entry.pinned && !entry.downloaded);
  const size = (files: CachedEntry[]) => (files.reduce((sum, e) => sum + e.size_bytes, 0) / 1048576).toFixed(1);
  const changed = dir.trim() !== config.cache_dir || budget !== config.max_cache_gb;
  async function clear() {
    if (!window.confirm("清理所有目录中可删除的试听缓存？已下载、已喜欢、正在播放的文件和本地原曲都会保留。")) return;
    setBusy(true);
    try {
      const count = await api.clearCache();
      refresh(await api.listOfflineCache());
      flash(count ? `已清理 ${count} 个缓存文件` : "没有可清理的缓存文件");
    } catch (e) { flash(String(e), true); }
    finally { setBusy(false); }
  }
  return <div className="local-settings">
    <h2>音频缓存与下载</h2>
    <p className="glass-desc">更改目录后，新播放和下载的音频使用新位置。已有文件留在原处，仍可播放和管理。</p>
    <form onSubmit={async e => {
      e.preventDefault();
      setBusy(true);
      try {
        await api.configureCache(dir.trim(), budget);
        saved(dir.trim(), budget);
        flash("缓存设置已生效");
      } catch (err) { flash(String(err), true); }
      finally { setBusy(false); }
    }}>
      <label className="setting-line">
        <span>自动设置缓存上限<span className="view-sub">按缓存所在磁盘可用空间的 10% 调整，最少 1 GB，最多 15 GB。</span></span>
        <input type="checkbox" role="switch" checked={automatic} onChange={e => setAutomatic(e.target.checked)} />
      </label>
      <div className="cache-fields">
        <div className="form-row"><label htmlFor="cache-dir">缓存目录</label>
          <div className="button-row"><input id="cache-dir" required value={dir} onChange={e => setDir(e.target.value)} placeholder="请选择本机磁盘上的文件夹" />
            <BrowseFolder flash={flash} select={setDir} />
            <button type="button" className="qq-btn" disabled={!dir.trim()} onClick={() => invoke("open_folder", { path: dir.trim() }).catch(e => flash(String(e), true))}>打开文件夹</button></div>
        </div>
        <div className="form-row"><label htmlFor="cache-limit">缓存上限 (GB)</label>
          <input id="cache-limit" disabled={automatic} required type="number" min={1} max={1024} placeholder="自动" value={automatic ? "" : limit} onChange={e => setLimit(e.target.value)} /></div>
        <button className="qq-btn primary" disabled={busy || !changed || !dir.trim()}>保存缓存设置</button>
      </div>
      {!config.cache_dir && <p className="glass-desc" role="alert">未检测到非系统固定磁盘。请先选择目录，再播放在线音乐或下载。</p>}
    </form>
    <div className="setting-line"><span>离线文件共 {size(entries)} MB<span className="view-sub">其中试听缓存 {size(disposable)} MB。清理时保留下载、喜欢和播放中的文件。</span></span>
      <button className="qq-btn" disabled={busy || !disposable.length} onClick={clear}><Trash2 size={15} />清理缓存</button></div>
    <h2>本机资料</h2>
    <p className="glass-desc">无需登录 Music1。歌单、喜欢、历史、歌词设置和播放偏好都保存在此目录。</p>
    <div className="form-row"><div className="button-row">
      <input readOnly aria-label="本机资料目录" value={profile.dir} onFocus={e => e.target.select()} />
      <button className="qq-btn" onClick={() => invoke("open_folder", { path: profile.dir }).catch(e => flash(String(e), true))}>打开资料目录</button>
    </div></div>
    <p className="view-sub">备份前请先退出 Music1，再复制整个 .music1 文件夹。资料可能包含网盘令牌和 API 密钥，请勿分享。</p>
  </div>;
}
