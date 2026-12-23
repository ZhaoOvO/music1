// 5sing's legacy metadata endpoints only support HTTP. Never send credentials or follow redirects.
const headers = { Referer: "https://5sing.kugou.com/" };
const songId = /^(yc|fc|bz)-([1-9]\d{0,14})$/;

function request(url) {
  const response = host.http({ url, headers, anonymous: true, follow_redirects: false });
  return response.status === 200 ? response.body : null;
}

function songApi(method, type, id) {
  const body = request("http://mobileapi.5sing.kugou.com/song/" + method + "?" +
    host.qs({ songtype: type, songid: id }));
  if (!body) return null;
  const result = JSON.parse(body);
  if (!result.success) return host.unavailable(result.code);
  if (method === "getSongUrl" && host.isPreview(result)) return host.previewOnly();
  return result.data;
}

function text(html) {
  return String(html || "").replace(/<(?!\d+[:,])[^>]*>/g, "").replace(/&nbsp;/g, " ")
    .replace(/&quot;/g, '"').replace(/&#39;|&apos;/g, "'")
    .replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&").trim();
}

globalThis.plugin = {
  meta: { id: "fivesing", name: "5sing", version: "1.0.0" },

  search(query, limit = 20) {
    // Don't forward pasted links, e-mail addresses or key/value credentials over HTTP.
    if (!query.trim() || /:\/\/|[@\r\n\\]|\w+=/.test(query)) return [];
    const tracks = [];
    for (let page = 1; page <= 3 && tracks.length < limit; page++) {
      const before = tracks.length;
      const body = request("http://search.5sing.kugou.com/home/json?" + host.qs({ keyword: query, page }));
      if (!body) break;
      const { list, pageInfo } = JSON.parse(body);
      if (!Array.isArray(list)) throw new Error("Invalid 5sing catalog");
      for (const song of list) {
        const id = song.typeEname + "-" + song.songId;
        const title = text(song.songName);
        if (!songId.test(id) || !title || Number(song.status) !== 1) continue;
        tracks.push({
          id, source: "fivesing", title,
          artist: text(song.singer) || text(song.nickName),
          album: "", duration_sec: 0, cover_url: null, isrc: null, extra: {},
        });
        if (tracks.length >= limit) break;
      }
      if (tracks.length === before || !(page < Number(pageInfo?.totalPages))) break;
    }
    return tracks;
  },

  getStream(track, quality) {
    const key = songId.exec(track.id);
    if (!key || quality === "hires") return null;
    const data = songApi("getSongUrl", key[1], key[2]);
    if (!data || String(data.songid) !== key[2] || data.songtype !== key[1]) return null;
    if (host.isPreview(data)) return host.previewOnly();
    // SQ is often a 320 kbps MP3, not lossless. Trust only the provider's HTTPS audio CDN.
    for (const tier of quality === "standard" ? ["lq"] : ["sq", "hq", "lq"]) {
      const url = data[tier + "url"];
      if (typeof url !== "string") continue;
      const media = /^https:\/\/wsaudiobssdlbig(?:\.cloud)?\.kugou\.com\/[\w/-]+\.(mp3|flac|m4a|aac)(?:\?[^\s#\\]*)?$/i.exec(url);
      if (!media) continue;
      const ext = media[1].toLowerCase();
      if (ext === "flac" && quality !== "lossless") continue;
      return {
        url, headers, ext,
        quality: ext === "flac" ? "lossless" : tier === "lq" ? "standard" : "high",
        resolved_from: "fivesing",
      };
    }
    return null;
  },

  getLyric(track) {
    const key = songId.exec(track.id);
    if (!key) return { lrc: "" };
    const data = songApi("newget", key[1], key[2]);
    if (data?.dynamicWords && String(data.ID) === key[2] && data.SK === key[1]) {
      return { lrc: data.dynamicWords.trim() };
    }
    const html = request(`https://5sing.kugou.com/${key[1]}/${key[2]}.html`);
    const lyrics = html?.match(/<!--lrc-->([\s\S]*?)<!--lrc-->/)?.[1];
    return { lrc: text(lyrics?.replace(/<br\s*\/?>/gi, "\n")) };
  },
};
