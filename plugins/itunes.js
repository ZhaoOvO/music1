const numeric = /^[1-9]\d{0,14}$/;
const cover = /^https:\/\/is\d+-ssl\.mzstatic\.com\/image\/thumb\/[\w./-]+\.(?:jpg|png|webp)$/i;
// Podcast feeds are publisher-controlled. Accept known audio hosts, not arbitrary enclosure URLs.
const media = /^https:\/\/(?:[\w-]+\.)*(?:xmcdn\.com|ximalaya\.com|xyzcdn\.net|xiaoyuzhoufm\.com|fireside\.fm|buzzsprout\.com|simplecast\.com|libsyn\.com|megaphone\.fm|podtrac\.com|acast\.com|podigee\.com|omny\.fm|podcastone\.com|npr\.org|bbc\.co\.uk|bbci\.co\.uk|art19\.com|podbean\.com|transistor\.fm|captivate\.fm|soundon\.fm|firstory\.me|typlog\.com)\/[^\s\\]+$/i;
function episodes(action, params) {
  const response = host.http({ url: `https://itunes.apple.com/${action}?` + host.qs({ ...params, entity: "podcastEpisode", country: "cn" }),
    anonymous: true, follow_redirects: false, timeout_ms: 4200 });
  if (response.status !== 200) return [];
  const { results } = JSON.parse(response.body);
  if (!Array.isArray(results)) throw new Error("Invalid episode data");
  return results.filter(t => t?.kind === "podcast-episode" && t.episodeContentType === "audio" && numeric.test(t.trackId) && numeric.test(t.collectionId) && t.trackName);
}
function audio(t) {
  return /^(mp3|m4a|aac)$/i.test(t.episodeFileExtension) && media.test(t.episodeUrl) && !host.isPreview(t);
}
globalThis.plugin = {
  meta: { id: "itunes", name: "Apple 播客", version: "1.0.0" },
  search(query, limit = 20) {
    if (!query.trim() || limit <= 0) return [];
    return episodes("search", { term: query, limit: Math.min(limit, 50) }).slice(0, limit).map(t => ({
      source: "itunes", id: String(t.trackId), title: t.trackName, artist: t.collectionName || "",
      album: t.releaseDate?.slice(0, 10) || "", duration_sec: Math.max(0, Math.round(t.trackTimeMillis / 1000) || 0),
      cover_url: cover.test(t.artworkUrl160) ? t.artworkUrl160 : null, isrc: null,
      extra: { collection: String(t.collectionId), web_only: audio(t) ? "0" : "1", downloadable: "0" },
    }));
  },
  getStream(track, quality) {
    const id = track.extra?.collection;
    if (quality !== "standard" || !numeric.test(id) || !numeric.test(track.id)) return null;
    const same = t => String(t.trackId) === track.id && String(t.collectionId) === id;
    // Resolve from the current feed rather than retaining an expiring URL in the library.
    const item = episodes("lookup", { id, limit: 50 }).find(same) || episodes("search", { term: track.title, limit: 10 }).find(same);
    if (!item || !audio(item)) return null;
    return { url: item.episodeUrl, quality, ext: item.episodeFileExtension.toLowerCase(), resolved_from: "itunes", cacheable: false };
  },
};
