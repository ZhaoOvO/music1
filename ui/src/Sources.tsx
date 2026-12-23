import { useEffect, useState } from "react";
import { ExternalLink, X } from "lucide-react";
import { api } from "./api";
import { keyOf } from "./library";
import { qualities } from "./PlayerBar";
import { catalogOnly, episodes, hasWebPlayer, indexes, ONLINE_LABELS, SOURCE_LABELS, standalone, type AppConfig, type Inspection, type Quality, type SourceSettings, type Track } from "./types";

export const credentialHints: Record<string, string> = {
  spotify: "Spotify Web API 访问令牌（不是 Cookie，过期后需更新）",
  jamendo: "Jamendo 应用凭据，格式：client_id=你的应用 ID",
  joox: "JOOX 合作方凭据，格式：key=…; country=…; uid=…; usk=…",
  tidal: "TIDAL API 访问令牌（不是 Cookie）",
  soundcloud: "SoundCloud API 访问令牌（不是 Cookie）",
  youtube: "YouTube Data API v3 密钥（只用于关键词搜索）",
  lrts: "懒人听书官网 Cookie（用于搜索书名）",
};
const notes: Record<string, string> = {
  apple: "曲库匹配 · 官网独立播放", spotify: "曲库匹配 · 需访问令牌", deezer: "曲库匹配", qianqian: "曲库匹配 · 歌词",
  joox: "直接播放需合作方凭据", jamendo: "关键词搜索需 client_id", fivesing: "手动搜索 · 明文 HTTP",
  qishui: "仅有试听时自动换源", bilibili: "视频音轨",
  bodian: "粘贴波点分享链接", suno: "英文曲风或作品链接", youtube: "视频链接或 API 密钥",
  tidal: "需访问令牌", soundcloud: "需访问令牌", gdstudio: "网易云曲库与歌词",
  fma: "Internet Archive 馆藏", opengameart: "公开音频附件", wikimedia: "公开音频",
  ximalaya: "免费节目", itunes: "部分节目仅限官网", lizhi: "粘贴节目或声音单链接",
  qingting: "官网收听", lrts: "书籍链接或登录搜索",
  htqyy: "手动搜索 · 明文 HTTP",
};

export function SourcePreferences({ config, logged, busy, save, authorize }: {
  config: AppConfig; logged: string[]; busy: boolean;
  save: (values: AppConfig["source_settings"]) => void; authorize: (id: string) => void;
}) {
  const values = config.source_settings;
  return <section className="source-preferences">
    <div className="section-title-row"><h2>音源偏好</h2><button className="link-btn" onClick={() => document.getElementById("scripts")?.scrollIntoView()}>编辑音源脚本</button></div>
    <p className="glass-desc">更改自动保存。手动选源优先。仅曲库的平台提供歌曲信息，播放时匹配其他音源。公开音频、节目和第三方索引需在「更多音源」中选择。</p>
    <div className="source-line view-sub"><span>平台</span><span>授权</span><span>优先级</span><span>首选音质</span></div>
    {Object.entries(ONLINE_LABELS).map(([id, name]) => {
      const value = values[id] ?? { priority: "normal", quality: null };
      const update = (patch: Partial<SourceSettings>) => save({ ...values, [id]: { ...value, ...patch } });
      const auth = credentialHints[id] || ["netease", "qq", "bilibili", "kuwo", "qishui"].includes(id);
      const fixed = catalogOnly(id) ? "仅曲库" : ["qingting", "lrts"].includes(id) ? "官网收听"
        : standalone(id) || id === "qishui" ? "平台提供" : ["kugou", "audius", "ccmixter"].includes(id) ? "标准" : null;
      const note = notes[id] || (indexes[id] && "第三方索引 · 手动搜索");
      return <div className="source-line" key={id}>
        <span>{name}{note && <small>{note}</small>}</span>
        {auth ? <button className="link-btn" aria-label={`${name}平台授权`} onClick={() => authorize(id)}>{logged.includes(id) ? "已保存" : "配置凭据"}</button> : <span className="view-sub">{id === "apple" ? "网页登录" : "公开接口"}</span>}
        {standalone(id) || indexes[id] || ["bodian", "suno", "youtube", "jiosaavn", "qobuz"].includes(id) ? <span className="view-sub">单独搜索</span> :
          <select disabled={busy} aria-label={`${name}优先级`} value={value.priority} onChange={e => update({ priority: e.target.value as SourceSettings["priority"] })}>
            <option value="first">优先</option><option value="normal">默认</option><option value="last">靠后</option>
          </select>}
        {fixed ? <span className="view-sub">{fixed}</span> : <select disabled={busy} aria-label={`${name}首选音质`} value={value.quality ?? ""} onChange={e => update({ quality: (e.target.value || null) as Quality | null })}>
          <option value="">跟随全局</option>
          {(Object.keys(qualities) as Quality[]).map(q => (q !== "hires" || id === "qq" || id === "netease") && <option key={q} value={q}>{qualities[q]}</option>)}
        </select>}
      </div>;
    })}
  </section>;
}

export function SourceInspector({ tracks, close, openWeb }: {
  tracks: Track[]; close: () => void; openWeb: (track: Track) => void;
}) {
  const [results, setResults] = useState<Record<string, Inspection>>({});
  const [others, setOthers] = useState<Track[]>([]);
  const [matching, setMatching] = useState(false);
  const [message, setMessage] = useState("");
  const song = tracks[0];
  useEffect(() => {
    let stopped = false;
    const pending = (others.length ? others : tracks).values();
    async function check() {
      for (const track of pending) {
        let result: Inspection;
        try { result = await api.inspectSource(track); }
        catch (e) { result = { status: "failed", detail: String(e), quality: null }; }
        if (stopped) return;
        setResults(prev => ({ ...prev, [keyOf(track)]: result }));
      }
    }
    for (let i = 0; i < 3; i++) void check();
    return () => { stopped = true; };
  }, [tracks, others]);
  async function match() {
    setMatching(true);
    try {
      const found = await api.sourceOptions(song, tracks.map(keyOf));
      if (found.length) setOthers(found);
      else setMessage("没有匹配到其他同版音源");
    } catch (e) { setMessage(String(e)); }
    finally { setMatching(false); }
  }
  return <>
    <div className="dismiss-layer inspect-dismiss" onClick={close} />
    <aside className="queue-drawer source-inspector" aria-label="音源检测">
      <div className="menu-heading"><strong>音源检测</strong><button autoFocus className="icon-btn" title="关闭音源检测" onClick={close}><X size={16} /></button></div>
      <div className="mini-title">{song.title} · {song.artist}</div>
      <p className="glass-desc">{standalone(song.source) ? `${episodes[song.source] ? "节目" : "公开音频"}仅使用原平台，不匹配同名歌曲。` : "只检查音频开头，不改变播放队列。完整播放以实际解码为准。"}</p>
      <div className="queue-scroll" aria-live="polite">
        {[...tracks, ...others].map(t => {
          const result = results[keyOf(t)];
          return <div className="setting-line" key={keyOf(t)}>
            <span>{SOURCE_LABELS[t.source] || t.source}{result?.quality && ` · ${qualities[result.quality]}`}
              <span className="view-sub" data-status={result?.status}>{result?.detail ?? "检测中…"}</span>
            </span>
            {hasWebPlayer(t.source) && <button className="link-btn" onClick={() => openWeb(t)}>{t.source === "gdstudio" ? "网易云" : "官网"}<ExternalLink size={14} /></button>}
          </div>;
        })}
      </div>
      {message ? <p role="status">{message}</p> : !standalone(song.source) && !others.length && <button className="qq-btn" disabled={matching || tracks.some(t => !results[keyOf(t)])} onClick={match}>{matching ? "匹配中…" : "查找其他同版音源"}</button>}
    </aside>
  </>;
}
