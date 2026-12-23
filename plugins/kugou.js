const headers = { Referer: "https://m.kugou.com/" };
const hashId = /^[a-f0-9]{32}$/i;
const albumId = /^\d{1,20}$/;

function kugouUrl(value) {
  return typeof value === "string" && /^https?:\/\/(?:[a-z0-9-]+\.)+kugou\.com\/[^\s\\]+$/i.test(value)
    ? value.replace(/^http:/i, "https:") : null;
}

function request(url) {
  return host.http({ url, headers, anonymous: true, timeout_ms: 3500 });
}

function result(resp) {
  if (resp.status !== 200) return null;
  const data = JSON.parse(resp.body);
  if (Number(data.status) !== 1) {
    const code = Number(data.errcode) || Number(data.fail_process);
    return code ? host.unavailable(code) : null;
  }
  return data;
}

globalThis.plugin = {
  meta: { id: "kugou", name: "酷狗音乐", version: "1.1.0" },

  search(query, limit) {
    const pagesize = Math.min(Number(limit) || 20, 100);
    const path = "/api/v3/search/song?" + host.qs({ keyword: query, page: 1, pagesize, showtype: 0, format: "json" });
    let resp = request("https://mobiles.kugou.com" + path);
    if (!resp.status || resp.status >= 500) resp = request("https://msearch.kugou.com" + path);
    const songs = result(resp)?.data?.info || [];
    return songs.filter(s => hashId.test(s?.hash) && s.songname).slice(0, pagesize).map(s => ({
      id: s.hash.toLowerCase(), source: "kugou", title: s.songname,
      artist: s.singername || "", album: s.album_name || "",
      duration_sec: Math.max(0, Math.round(Number(s.duration) || 0)),
      cover_url: kugouUrl(s.trans_param?.union_cover)?.replace("{size}", "400") || null,
      isrc: null, is_vip: Number(s.privilege) === 10,
      extra: albumId.test(s.album_id) ? { album_id: String(s.album_id) } : {},
    }));
  },

  // The public player serves the standard rendition, even for high-bitrate hashes.
  getStream(track) {
    if (!hashId.test(track.id)) return null;
    const params = { cmd: "playInfo", hash: track.id };
    if (albumId.test(track.extra?.album_id)) params.album_id = track.extra.album_id;
    const info = result(request("https://m.kugou.com/app/i/getSongInfo.php?" + host.qs(params)));
    if (!info) return null;
    const clip = info.trans_param?.hash_offset?.clip_hash;
    if (host.isPreview(info) || (clip && clip.toLowerCase() === info.hash?.toLowerCase()) ||
        (info.timeLength > 0 && Number(info.timeLength) + 2 < track.duration_sec)) return host.previewOnly();
    const backups = Array.isArray(info.backup_url) ? info.backup_url : [];
    const [url, ...backup_urls] = new Set([info.url, ...backups].map(kugouUrl).filter(Boolean));
    return url ? { url, backup_urls, headers, quality: "standard", ext: "mp3", resolved_from: "kugou" } : null;
  },

  getLyric(track) {
    if (!hashId.test(track.id)) return { lrc: "" };
    const resp = request("https://m.kugou.com/app/i/krc.php?" + host.qs({
      cmd: 100, keyword: `${track.artist} - ${track.title}`, hash: track.id, timelength: track.duration_sec * 1000,
    }));
    // The endpoint can return a different song when it has no matching lyrics.
    const lrc = resp.status === 200 ? resp.body : "";
    const hash = lrc.match(/\[hash:([a-f0-9]{32})\]/i)?.[1];
    if (hash && hash.toLowerCase() !== track.id.toLowerCase()) return { lrc: "" };
    return { lrc: /\[\d+:\d+|\[\d+,\d+\]<\d+,\d+,\d+>/.test(lrc) ? lrc : "" };
  },
};
