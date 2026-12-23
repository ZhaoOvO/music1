const numeric = /^[1-9]\d{0,15}$/;
function request(params) {
  const res = host.http({ url: "https://music-api.gdstudio.xyz/api.php?" + host.qs(params), anonymous: true, follow_redirects: false, timeout_ms: 5000 });
  if (res.status !== 200) return null;
  return JSON.parse(res.body);
}
globalThis.plugin = {
  meta: { id: "gdstudio", name: "GD 音乐台", version: "1.0.0" },
  search(query, limit = 20) {
    if (!query.trim() || limit <= 0) return [];
    const items = request({ types: "search", source: "netease", name: query, count: Math.min(20, limit), pages: 1 });
    if (!items) return [];
    if (!Array.isArray(items)) throw new Error("Invalid GDStudio response");
    return items.filter(t => t?.source === "netease" && numeric.test(t.id) && t.name && Array.isArray(t.artist)).slice(0, limit).map(t => ({
      id: String(t.id), source: "gdstudio", title: t.name, artist: t.artist.join(" / "), album: t.album || "",
      duration_sec: 0, cover_url: null, isrc: null, extra: {},
    }));
  },
  getLyric(track) {
    if (!numeric.test(track.id)) return null;
    const result = request({ types: "lyric", source: "netease", id: track.id });
    return result?.lyric ? { lrc: result.lyric, trans_lrc: result.tlyric || null } : null;
  },
};
