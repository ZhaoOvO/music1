const songUrl = /^https:\/\/suno\.com\/song\/([a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12})$/;
const library = "https://suno.com/music-library/";
const cover = /^https:\/\/cdn2\.suno\.ai\/[\w-]+\.jpeg$/;

function request(url) {
  const response = host.http({ url, anonymous: true, timeout_ms: 5000, follow_redirects: false });
  return response.status === 200 ? response.body : null;
}

function track(id, title, artist, duration, image) {
  return {
    id, source: "suno", title, artist: typeof artist === "string" ? artist : "", album: "",
    duration_sec: duration > 0 && duration <= 0xffffffff ? Math.round(duration) : 0,
    cover_url: typeof image === "string" && cover.test(image) ? image : null, isrc: null,
    extra: { track_view_url: "https://suno.com/song/" + id, downloadable: "0" },
  };
}

function genrePage(query) {
  const link = /^https:\/\/suno\.com\/music-library\/((?:genres|moods)\/[a-z0-9-]+)$/.exec(query);
  if (link) return request(library + link[1]);
  // Free-text song search requires sign-in. Match only genres published in the public index.
  if (!/^[a-z0-9 &-]+$/i.test(query)) return null;
  const key = query.toLowerCase().replace(/&/g, "and").replace(/[ -]/g, "");
  if (!key) return null;
  const index = request(library + "genres");
  if (!index) return null;
  for (const [, slug] of index.matchAll(/href="\/music-library\/genres\/([a-z0-9-]+)"/g)) {
    if (slug.replace(/-/g, "") === key) return request(library + "genres/" + slug);
  }
  return null;
}

globalThis.plugin = {
  meta: { id: "suno", name: "Suno", version: "1.0.0" },

  search(query, limit = 25) {
    query = query.trim();
    if (!query || limit <= 0) return [];
    if (/^https:\/\//i.test(query)) query = query.split(/[?#]/, 1)[0].replace(/\/$/, "");
    const id = songUrl.exec(query)?.[1];
    if (id) {
      const body = request("https://studio-api.prod.suno.com/api/clip/" + id + "/");
      if (!body) return [];
      const clip = JSON.parse(body);
      if (clip?.id !== id || clip.status !== "complete" || clip.is_public !== true || clip.is_hidden || clip.is_trashed ||
          typeof clip.title !== "string" || !clip.title.trim()) return [];
      return [track(id, clip.title, clip.display_name || "", clip.metadata?.duration, clip.image_url)];
    }
    const html = genrePage(query);
    if (!html) return [];
    const images = new Map();
    for (const [, image, key] of html.matchAll(/src="(https:\/\/cdn2\.suno\.ai\/(?:image_)?([a-f0-9-]{36})(?:_\w+)?\.jpeg)"/g)) {
      images.set(key, image);
    }
    const tracks = [];
    for (const [, json] of html.matchAll(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/g)) {
      const list = JSON.parse(json);
      if (list?.["@type"] !== "ItemList" || !Array.isArray(list.itemListElement)) continue;
      for (const entry of list.itemListElement) {
        const song = entry?.item;
        const key = typeof song?.url === "string" && songUrl.exec(song.url)?.[1];
        if (!key || song["@type"] !== "MusicRecording" || typeof song.name !== "string" || !song.name.trim()) continue;
        const [, h = 0, m = 0, s = 0] = /^PT(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?$/.exec(song.duration) || [];
        tracks.push(track(key, song.name, song.byArtist?.name, h * 3600 + m * 60 + Number(s), images.get(key)));
        if (tracks.length >= limit) return tracks;
      }
    }
    return tracks;
  },

  // The public clip API lists M4A-Opus, which the player's decoder doesn't support.
  getStream() { return null; },
};
