globalThis.plugin = {
  meta: { id: "soundcloud", name: "SoundCloud", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const token = host.cookie().trim().replace(/^OAuth +/i, "");
    if (!/^[A-Za-z0-9._~+/-]+=*$/.test(token)) {
      host.verificationRequired = true;
      return [];
    }
    const max = Math.min(limit, 200);
    const response = host.http({
      url: "https://api.soundcloud.com/tracks?" + host.qs({ q: query, limit: max, linked_partitioning: true }),
      headers: { Authorization: "OAuth " + token, Accept: "application/json; charset=utf-8" },
      anonymous: true, follow_redirects: false, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const items = JSON.parse(response.body)?.collection;
    if (!Array.isArray(items)) throw new Error("Invalid SoundCloud catalog response");
    const tracks = [];
    for (const item of items) {
      const id = /^soundcloud:tracks:([A-Za-z0-9_-]{1,64})$/.exec(item?.urn)?.[1];
      if (!id || !item.title || item.sharing !== "public") continue;
      if (!/^https:\/\/soundcloud\.com\/[A-Za-z0-9_-]+\/[A-Za-z0-9_-]+$/.test(item.permalink_url)) continue;
      const cover = item.artwork_url;
      tracks.push({
        id, source: "soundcloud", title: item.title, artist: item.metadata_artist || item.user?.username || "",
        album: "", duration_sec: Math.max(0, Math.round(item.duration / 1000) || 0),
        cover_url: /^https:\/\/i\d+\.sndcdn\.com\/artworks-[\w-]+\.(?:jpg|png)$/.test(cover) ? cover : null,
        isrc: item.isrc || null,
        extra: { track_view_url: item.permalink_url, downloadable: "0", has_preview: item.access === "preview" ? "1" : "0" },
      });
      if (tracks.length >= max) break;
    }
    return tracks;
  },

  // SoundCloud's official API now provides HLS, not full progressive streams.
  getStream(track) {
    return track.extra?.has_preview === "1" ? host.previewOnly() : null;
  },
};
