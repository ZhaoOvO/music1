const tracks = "https://api.audius.co/v1/tracks/";
const trackId = /^[A-Za-z0-9]{1,32}$/;
const artwork = /^https:\/\/(?:v\.monophonic\.digital|audius-nodes\.com|val\d+\.open-audio-validator\.com|audius-creator-\d+\.theblueprint\.xyz|audius-content-\d+\.figment\.io|audius-\d+\.staked\.cloud|validator\.stuffisup\.com)\/content\/[A-Za-z0-9]+\/480x480\.jpg$/;

function request(path, params) {
  const response = host.http({
    url: tracks + path + "?" + host.qs({ ...params, app_name: "Music1" }),
    anonymous: true,
  });
  if (response.status !== 200) return host.unavailable(response.status);
  return JSON.parse(response.body).data;
}

function publicStream(item) {
  return item.access?.stream === true && item.is_streamable && !item.is_stream_gated && item.is_available !== false;
}

globalThis.plugin = {
  meta: { id: "audius", name: "Audius", version: "1.0.0" },

  search(query, limit) {
    if (!query.trim() || limit <= 0) return [];
    const items = request("search", { query, limit });
    if (!items) return [];
    return items.filter(item => item && trackId.test(item.id || "") && item.title && publicStream(item))
      .slice(0, limit).map(item => {
        const cover = item.artwork?.["480x480"];
        return {
          id: String(item.id), source: "audius", title: item.title, artist: item.user?.name || "",
          album: item.album_backlink?.playlist_name || "", duration_sec: Math.max(0, Math.round(item.duration) || 0),
          cover_url: artwork.test(cover) ? cover : null, isrc: item.isrc || null,
          extra: { downloadable: item.is_downloadable && item.access.download && !item.is_download_gated ? "1" : "0" },
        };
      });
  },

  getStream(track, quality) {
    if (quality !== "standard" || !trackId.test(track.id || "")) return null;
    // Access may have changed since search; the public stream route can serve a gated preview.
    const item = request(track.id);
    if (!item || item.id !== track.id) return null;
    if (host.isPreview(item)) return host.previewOnly();
    if (!publicStream(item)) return item.preview?.url ? host.previewOnly() : host.unavailable(403);
    return {
      url: tracks + track.id + "/stream?app_name=Music1",
      quality: "standard", ext: "mp3", resolved_from: "audius",
      cacheable: !!(item.is_downloadable && item.access.download && !item.is_download_gated),
    };
  },
};
