const TRACK_ID = /^[A-Za-z0-9+_]{22}==$/;
const API = "https://cache.api.joox.com/";

function request(path) {
  const response = host.http({ url: API + path, anonymous: true, follow_redirects: false });
  if (response.status !== 200) return null;
  const data = JSON.parse(response.body);
  const code = data.error_code ?? data.code;
  if (Number(code)) return host.unavailable(code);
  return data;
}

function detail(id) {
  // Partner access only. Never substitute a shared signing key, account or location.
  const auth = host.cookie();
  const field = name => auth.match(new RegExp(`(?:^|;)\\s*${name}=([^;]+)`))?.[1].trim();
  const key = field("key"), country = field("country"), uid = field("uid"), usk = field("usk");
  if (!key || !/^[a-z]{2}$/.test(country || "") || !uid || !usk) {
    host.verificationRequired = true;
    return null;
  }
  const query = host.qs({ country, lang: "zh_cn", lyric: 1, fs: 1, im: 0, uid, usk })
    .replace(/[!'()*]/g, c => "%" + c.charCodeAt(0).toString(16).toUpperCase());
  const secret = host.md5(key + query + "&id=" + encodeURIComponent(id));
  return request(`openjoox2/v1/track/${id}?${query}&secret=${secret}`);
}

globalThis.plugin = {
  meta: { id: "joox", name: "JOOX", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const data = request("openjoox/v3/search?" + host.qs({ keyword: query, lang: "zh_cn" }));
    if (!data) return [];
    if (!Array.isArray(data.section_list)) throw new Error("Invalid JOOX search response");
    const tracks = [];
    for (const section of data.section_list) {
      for (const item of section.item_list || []) {
        // Each result groups alternative releases of the same song.
        const song = item.song?.find(({ song_info: s }) => s?.name && TRACK_ID.test(s.id) && s.is_playable !== false)?.song_info;
        if (!song) continue;
        const image = song.images?.find(i => /^https:\/\/(?:image|imgcache)\.joox\.com\/[^\s\\]+$/i.test(i.url));
        tracks.push({
          id: song.id, source: "joox", title: song.name,
          artist: (song.artist_list || []).map(a => a.name).filter(Boolean).join(" / "),
          album: song.album_name || "", duration_sec: Math.max(0, Math.round(song.play_duration) || 0),
          cover_url: image?.url || null, is_vip: Number(song.vip_flag) > 0, extra: { downloadable: "0" },
        });
        if (tracks.length >= limit) return tracks;
      }
    }
    return tracks;
  },

  getStream(track, quality) {
    if (!TRACK_ID.test(track.id) || !["standard", "high", "lossless"].includes(quality)) return null;
    const song = detail(track.id);
    if (!song || song.id !== track.id) return null;
    if (host.isPreview(song)) return host.previewOnly();
    if (song.is_playable === false || !Array.isArray(song.play_url_list)) return null;
    const formats = { lossless: ["F000"], high: ["M800", "M400"], standard: ["M500", "C400", "M200", "C200"] };
    for (const prefix of formats[quality]) {
      for (const url of song.play_url_list) {
        if (typeof url !== "string") continue;
        const media = url.match(/^https:\/\/(?:[\w-]+\.)+joox\.com\/([A-Z]\d{3})[\w+-]+\.(mp3|m4a|flac)(?:\?[^\s\\#]*)?$/i);
        if (media?.[1] !== prefix) continue;
        const ext = media[2].toLowerCase();
        if ((ext === "flac") !== (quality === "lossless")) continue;
        return { url, quality, ext, resolved_from: "joox" };
      }
    }
    return null;
  },
};
