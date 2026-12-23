const episodeId = /^[1-9]\d{0,14}$/;
const freeAudio = /^https:\/\/aod\.cos\.tx\.xmcdn\.com\/storages\/[\w-]+-audiofree[\w-]*\/(?:[\w-]+\/)+[\w-]+\.m4a$/;

function request(url) {
  const response = host.http({ url, anonymous: true, timeout_ms: 5000, follow_redirects: false });
  if (response.status !== 200) return host.unavailable(response.status);
  return JSON.parse(response.body);
}

globalThis.plugin = {
  meta: { id: "ximalaya", name: "喜马拉雅", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const rows = Math.min(limit, 50);
    const result = request("https://search.ximalaya.com/front/v1?" + host.qs({ core: "track", kw: query, page: 1, rows }));
    if (!result) return [];
    if (result.responseHeader?.status) {
      host.unavailable(result.responseHeader.status);
      return [];
    }
    const docs = result.response?.docs;
    if (!Array.isArray(docs)) throw new Error("Invalid Ximalaya search response");
    const tracks = [];
    for (const item of docs) {
      if (!Number.isSafeInteger(item?.id) || !episodeId.test(item.id) || typeof item.title !== "string" || !item.title.trim()) continue;
      if (item.is_paid !== false || item.isNoCopyright || item.isDraft || item.is_trailer_bool || host.isPreview(item)) continue;
      const cover = String(item.cover_path || item.album_cover_path || "").split("!", 1)[0];
      tracks.push({
        id: String(item.id), source: "ximalaya", title: item.title,
        artist: item.nickname || "", album: item.album_title || "",
        duration_sec: Math.max(0, Math.round(item.duration) || 0),
        cover_url: /^https?:\/\/imagev2\.xmcdn\.com\/(?:[\w-]+\/)+[\w-]+\.(?:jpe?g|png|webp)$/.test(cover) ? cover.replace(/^http:/, "https:") : null,
        isrc: null,
        extra: { track_view_url: "https://www.ximalaya.com/sound/" + item.id, downloadable: "0" },
      });
      if (tracks.length >= rows) break;
    }
    return tracks;
  },

  getStream(track, quality) {
    if (quality !== "standard" || typeof track.id !== "string" || !episodeId.test(track.id)) return null;
    const item = request("https://m.ximalaya.com/tracks/" + track.id + ".json");
    if (item?.id !== Number(track.id)) return null;
    if (host.isPreview(item)) return host.previewOnly();
    if (item.is_paid !== false || item.isVipFirst || item.isNoCopyright || item.price > 0) return null;
    const url = item.play_path_64 || item.play_path || item.play_path_32;
    if (typeof url !== "string" || !freeAudio.test(url)) return null;
    return { url, quality: "standard", ext: "m4a", resolved_from: "ximalaya", cacheable: false };
  },
};
