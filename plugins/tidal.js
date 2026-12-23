function durationSeconds(value) {
  const time = /^PT(?:(\d+)H)?(?:(\d+)M)?(?:(\d+(?:\.\d+)?)S)?$/.exec(value);
  if (!time) return 0;
  return Math.round((time[1] || 0) * 3600 + (time[2] || 0) * 60 + Number(time[3] || 0));
}

function coverUrl(artwork) {
  let fallback = null;
  for (const file of artwork?.attributes?.files || []) {
    if (!/^https:\/\/resources\.tidal\.com\/images\/[a-f0-9/]+\/\d+x\d+\.jpg$/i.test(file?.href)) continue;
    if (file.href.endsWith("/640x640.jpg")) return file.href;
    fallback = file.href;
  }
  return fallback;
}

globalThis.plugin = {
  meta: { id: "tidal", name: "TIDAL", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const token = host.cookie().trim().replace(/^Bearer +/i, "");
    if (!/^[A-Za-z0-9._~+/-]+=*$/.test(token)) {
      host.verificationRequired = true;
      return [];
    }
    const response = host.http({
      url: "https://openapi.tidal.com/v2/searchResults?" + host.qs({
        "filter[query]": query.trim(), countryCode: "US", include: "tracks.artists,tracks.albums.coverArt",
      }),
      headers: { Authorization: "Bearer " + token, Accept: "application/vnd.api+json" },
      anonymous: true, follow_redirects: false, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const result = JSON.parse(response.body);
    const refs = result?.data?.[0]?.relationships?.tracks?.data;
    if (!Array.isArray(refs)) throw new Error("Invalid TIDAL catalog response");
    // JSON:API included resources are unordered; only the relationship preserves ranking.
    const resources = new Map();
    for (const item of result.included || []) resources.set(item.type + ":" + item.id, item);
    const resolve = ref => ref && resources.get(ref.type + ":" + ref.id);
    const tracks = [];
    for (const ref of refs) {
      if (ref?.type !== "tracks" || !/^[1-9]\d{0,15}$/.test(ref.id)) continue;
      const item = resolve(ref);
      const data = item?.attributes;
      if (!data?.title) continue;
      const album = resolve(item.relationships?.albums?.data?.[0]);
      const artists = item.relationships?.artists?.data || [];
      tracks.push({
        id: String(ref.id), source: "tidal", title: data.version ? data.title + " (" + data.version + ")" : data.title,
        artist: artists.map(a => resolve(a)?.attributes?.name).filter(Boolean).join(" / "),
        album: album?.attributes?.title || "", duration_sec: durationSeconds(data.duration),
        cover_url: coverUrl(resolve(album?.relationships?.coverArt?.data?.[0])), isrc: data.isrc || null,
        extra: { track_view_url: "https://tidal.com/track/" + ref.id, downloadable: "0" },
      });
      if (tracks.length >= limit) break;
    }
    return tracks;
  },

  getStream() { return null; },
};
