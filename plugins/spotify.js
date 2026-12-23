globalThis.plugin = {
  meta: { id: "spotify", name: "Spotify", version: "1.0.0" },

  search(query, limit = 10) {
    if (!query.trim() || limit <= 0) return [];
    const token = host.cookie().trim().replace(/^Bearer +/i, "");
    if (!/^[A-Za-z0-9._~+/-]+=*$/.test(token)) {
      host.verificationRequired = true;
      return [];
    }
    // User tokens override the market; client-credentials tokens need one.
    const max = Math.min(limit, 10);
    const response = host.http({
      url: "https://api.spotify.com/v1/search?" + host.qs({ q: query, type: "track", limit: max, market: "US" }),
      headers: { Authorization: "Bearer " + token },
      anonymous: true, follow_redirects: false, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const items = JSON.parse(response.body)?.tracks?.items;
    if (!Array.isArray(items)) throw new Error("Invalid Spotify catalog response");
    const tracks = [];
    for (const item of items) {
      if (typeof item?.id !== "string" || !/^[A-Za-z0-9]{22}$/.test(item.id) || !item.name) continue;
      const cover = item.album?.images?.[0]?.url;
      tracks.push({
        id: item.id,
        source: "spotify",
        title: item.name,
        artist: (item.artists || []).map(a => a?.name).filter(Boolean).join(" / "),
        album: item.album?.name || "",
        duration_sec: Math.round((item.duration_ms || 0) / 1000),
        cover_url: /^https:\/\/i\.scdn\.co\/image\/[a-zA-Z0-9]+$/.test(cover) ? cover : null,
        isrc: item.external_ids?.isrc || null,
        extra: {
          track_view_url: "https://open.spotify.com/track/" + item.id,
          has_preview: item.preview_url ? "1" : "0",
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
