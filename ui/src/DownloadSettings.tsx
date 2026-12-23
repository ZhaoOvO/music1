import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { isTauri } from "./api";
import { BrowseFolder } from "./LocalSettings";

interface Settings {
  dir: string;
  grouping: "flat" | "artist" | "album";
  naming: "title" | "artist_title" | "title_artist";
  lyrics: boolean;
  cover: boolean;
  tags: "original" | "ape" | "id3v1" | "id3v2";
  latin1: boolean;
}

type Flash = (text: string, error?: boolean) => void;

export function DownloadSettings({ flash }: { flash: Flash }) {
  const [options, setOptions] = useState<Settings>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  function load() {
    setError("");
    invoke<Settings>("get_download_settings").then(setOptions, e => setError(String(e)));
  }
  useEffect(() => { if (isTauri()) load(); }, []);
  if (!isTauri()) return null;
  if (error) return <div className="setting-line" role="alert">无法读取下载设置：{error}
    <button className="qq-btn" onClick={load}>重试</button></div>;
  if (!options) return <p className="view-sub" role="status">正在读取下载设置…</p>;

  const saved = options;
  async function save(change: Partial<Settings>) {
    const settings = { ...saved, ...change };
    setBusy(true);
    try {
      await invoke("save_download_settings", { settings });
      setOptions(settings);
      if (change.dir !== undefined) flash(change.dir ? "新下载的歌曲将另存到所选目录" : "已停止另存，已有文件未更改");
    } catch (e) { flash(`未能保存下载设置：${e}`, true); }
    finally { setBusy(false); }
  }

  function choices<K extends "grouping" | "naming" | "tags">(key: K, label: string, items: Record<Settings[K], string>) {
    return <>
      <h2>{label}</h2>
      <div className="sound-options" role="group" aria-label={label} style={{ gridTemplateColumns: `repeat(${Object.keys(items).length}, 1fr)` }}>
        {Object.entries<string>(items).map(([value, text]) => <button type="button" key={value} aria-pressed={saved[key] === value}
          onClick={() => save({ [key]: value })}>{text}</button>)}
      </div>
    </>;
  }

  return <fieldset disabled={busy} aria-busy={busy} style={{ border: 0, margin: 0, padding: 0, minWidth: 0 }}>
    <h2>下载目录</h2>
    <p className="glass-desc">选择目录后，下载时会另存一份原格式音频。删除离线文件不会删除副本，重名文件会自动编号。</p>
    <div className="form-row">
      <div className="button-row service-actions">
        <input aria-label="下载目录" readOnly placeholder="未选择目录，仅保存离线文件" value={options.dir} title={options.dir} onFocus={e => e.target.select()} />
        <BrowseFolder flash={flash} select={dir => save({ dir })} />
        <button type="button" className="qq-btn" disabled={!options.dir} onClick={() => invoke("open_folder", { path: options.dir }).catch(e => flash(String(e), true))}>打开文件夹</button>
        {options.dir && <button type="button" className="link-btn" onClick={() => save({ dir: "" })}>停止另存</button>}
      </div>
    </div>
    {choices("grouping", "文件分类", { flat: "不分文件夹", artist: "按歌手", album: "按专辑" })}
    {choices("naming", "歌曲命名格式", { title: "歌曲名", artist_title: "歌手 - 歌曲名", title_artist: "歌曲名 - 歌手" })}
    <label className="setting-line">同时下载歌词（LRC）
      <input type="checkbox" role="switch" checked={options.lyrics} onChange={e => save({ lyrics: e.target.checked })} /></label>
    <label className="setting-line">同时下载专辑图片
      <input type="checkbox" role="switch" checked={options.cover} onChange={e => save({ cover: e.target.checked })} /></label>
    {choices("tags", "MP3 标签", { original: "保留原标签", ape: "APEv2", id3v1: "ID3v1", id3v2: "ID3v2" })}
    <p className="view-sub">只为另存的 MP3 写入歌名、歌手和专辑，不转换音频格式。{options.tags === "id3v1" && "ID3v1 仅写入每项不超过 30 个字符的 ASCII 文本，否则保留原标签。"}</p>
    {options.tags === "id3v2" && <div className="form-row">
      <label htmlFor="id3-encoding">ID3v2 编码</label>
      <select id="id3-encoding" value={options.latin1 ? "latin1" : "utf16"} onChange={e => save({ latin1: e.target.value === "latin1" })}>
        <option value="utf16">UTF-16（支持中文）</option>
        <option value="latin1">ISO-8859-1（无法表示的字段使用 UTF-16）</option>
      </select>
    </div>}
  </fieldset>;
}
