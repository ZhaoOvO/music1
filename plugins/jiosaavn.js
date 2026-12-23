const songUrl = /^https:\/\/www\.jiosaavn\.com\/song\/[a-zA-Z0-9_-]+\/([a-zA-Z0-9,_-]{11})$/;
const entities = { amp: "&", quot: '"', apos: "'", "#039": "'", "#39": "'", lt: "<", gt: ">" };

function text(value) {
  return typeof value === "string" ? value.replace(/&(amp|quot|apos|#039|#39|lt|gt);/g, (_, key) => entities[key]).trim() : "";
}

globalThis.plugin = {
  meta: { id: "jiosaavn", name: "JioSaavn", version: "1.0.0" },

  search(query, limit = 25) {
    query = query.trim();
    if (!query || limit <= 0) return [];
    const token = songUrl.exec(query.split(/[?#]/, 1)[0].replace(/\/$/, ""))?.[1];
    if (!token && /^https?:\/\//i.test(query)) return [];
    const params = token ? { __call: "webapi.get", token, type: "song" }
      : { __call: "search.getResults", q: query, p: 1, n: Math.min(limit, 50) };
    const response = host.http({
      url: "https://www.jiosaavn.com/api.php?" + host.qs({
        ...params, _format: "json", _marker: 0, api_version: 4, ctx: "web6dot0",
      }),
      anonymous: true, timeout_ms: 5000, follow_redirects: false,
    });
    if (response.status !== 200) return [];
    const data = JSON.parse(response.body);
    const songs = token ? data?.songs : data?.results;
    if (!Array.isArray(songs)) throw new Error("Invalid JioSaavn catalog response");
    const tracks = [];
    for (const song of songs) {
      const id = typeof song?.perma_url === "string" && songUrl.exec(song.perma_url)?.[1];
      const title = text(song?.title);
      if (!id || (token && id !== token) || song.type !== "song" || !title) continue;
      const info = song.more_info;
      const artists = info?.artistMap?.primary_artists;
      const duration = Number(info?.duration);
      tracks.push({
        id, source: "jiosaavn", title,
        artist: (Array.isArray(artists) && artists.map(a => text(a?.name)).filter(Boolean).join(", ")) || text(info?.music),
        album: text(info?.album),
        duration_sec: Number.isInteger(duration) && duration > 0 && duration <= 0xffffffff ? duration : 0,
        cover_url: typeof song.image === "string" && /^https:\/\/c\.saavncdn\.com\/\d{3}\/[\w-]+\.jpg$/.test(song.image) ? song.image : null,
        isrc: null, extra: { track_view_url: song.perma_url, downloadable: "0" },
      });
      if (token || tracks.length >= limit) break;
    }
    return tracks;
  },

  getStream() { return null; },
};
