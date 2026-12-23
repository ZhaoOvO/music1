globalThis.plugin = {
  meta: { id: "deezer", name: "Deezer", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const max = Math.min(limit, 100);
    const response = host.http({
      url: "https://api.deezer.com/search?" + host.qs({ q: query, limit: max }),
      anonymous: true, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const result = JSON.parse(response.body);
    if (result?.error?.code != null) {
      host.unavailable(result.error.code);
      return [];
    }
    if (!Array.isArray(result?.data)) throw new Error("Invalid Deezer catalog response");
    const tracks = [];
    for (const item of result.data) {
      if (!Number.isSafeInteger(item?.id) || item.id <= 0 || !item.title) continue;
      const cover = item.album?.cover_big || item.album?.cover_medium;
      tracks.push({
        id: String(item.id),
        source: "deezer",
        title: item.title,
        artist: item.artist?.name || "",
        album: item.album?.title || "",
        duration_sec: item.duration || 0,
        cover_url: /^https:\/\/[a-z0-9-]+\.dzcdn\.net\/images\/cover\/[a-f0-9]+\/[\w-]+\.jpg$/.test(cover) ? cover : null,
        isrc: item.isrc || null,
        extra: {
          track_view_url: "https://www.deezer.com/track/" + item.id,
          has_preview: item.preview ? "1" : "0",
        },
      });
      if (tracks.length >= max) break;
    }
    return tracks;
  },

  getStream(track) {
    return track.extra?.has_preview === "1" ? host.previewOnly() : null;
  },
};
