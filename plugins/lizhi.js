const origin = "https://www.lizhi.fm/";
const episodeId = /^[1-9]\d{0,19}$/;
const pageLink = /^https?:\/\/(?:www\.)?lizhi\.fm\/(voice|voicesheet)\/([1-9]\d{0,19})\/?(?:[?#].*)?$/i;

function episodes(kind, id) {
  const response = host.http({ url: origin + kind + "/" + id, anonymous: true, timeout_ms: 5000, follow_redirects: false });
  if (response.status !== 200) return [];

  // Next.js splits the JSON records across inline Flight frames. Only decode data, never run scripts.
  const frames = [];
  for (const match of response.body.matchAll(/<script>self\.__next_f\.push\((\[1,.*?\])\)<\/script>/gs)) {
    frames.push(JSON.parse(match[1])[1]);
  }
  const items = new Map();
  for (const line of frames.join("").split("\n")) {
    if (!line.includes('"voiceId"')) continue;
    // A length-prefixed text record can end immediately before the JSON row.
    const row = /[a-f0-9]+:(\[.*\])$/.exec(line);
    if (!row) continue;
    JSON.parse(row[1], (key, item) => {
      if (typeof item?.voiceId !== "string" || !episodeId.test(item.voiceId) || !item.name) return item;
      const free = kind === "voice" ? item.voiceId === id && item.isPay === false
        : item.payFlag === 0 && item.listenFirst === 0;
      if (free && !host.isPreview(item)) items.set(item.voiceId, item);
      return item;
    });
  }
  return Array.from(items.values());
}

globalThis.plugin = {
  meta: { id: "lizhi", name: "荔枝 FM", version: "1.0.0" },

  search(query, limit = 25) {
    const link = pageLink.exec(query.trim());
    if (!link || limit <= 0) return [];
    return episodes(link[1].toLowerCase(), link[2]).slice(0, limit).map(item => ({
      id: item.voiceId, source: "lizhi", title: item.name, artist: item.owner || item.userInfo?.name || "",
      album: "荔枝 FM · 节目", duration_sec: Math.max(0, Math.round(item.duration) || 0),
      cover_url: /^https:\/\/cdnimg\d+\.gzlzfm\.com\/audio_cover\/[\d/]+\.(?:jpg|png)$/.test(item.cover) ? item.cover : null,
      isrc: null, extra: { track_view_url: origin + "voice/" + item.voiceId, downloadable: "0" },
    }));
  },

  getStream(track, quality) {
    if (quality !== "standard" || typeof track.id !== "string" || !episodeId.test(track.id)) return null;
    const [item] = episodes("voice", track.id);
    const media = /^https?:\/\/(cdn\d+\.lizhi\.fm\/audio\/\d{4}\/\d{2}\/\d{2}\/(\d+)(?:_\w+)?\.mp3)$/.exec(item?.voiceTrack);
    if (!media || media[2] !== track.id) return null;
    return { url: "https://" + media[1], quality, ext: "mp3", resolved_from: "lizhi", cacheable: false };
  },
};
