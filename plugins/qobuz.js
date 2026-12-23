const entities = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " " };

function text(value) {
  return value.replace(/&(amp|lt|gt|quot|apos|nbsp|#\d+|#x[\da-fA-F]+);/g, (match, name) => {
    if (name[0] !== "#") return entities[name];
    const code = name[1] === "x" ? parseInt(name.slice(2), 16) : Number(name.slice(1));
    return code <= 0x10ffff ? String.fromCodePoint(code) : match;
  }).trim();
}

globalThis.plugin = {
  meta: { id: "qobuz", name: "Qobuz", version: "1.0.0" },

  search(query, limit = 25) {
    const term = query.trim();
    if (!term || term === "." || term === ".." || limit <= 0) return [];
    const response = host.http({
      url: "https://www.qobuz.com/us-en/search/tracks/" + encodeURIComponent(term),
      anonymous: true, follow_redirects: false, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const html = response.body;
    if (html.includes('class="EmptyStateTitle">No results for')) return [];
    const rows = /<div class="ListItem">([\s\S]*?)<\/li>/g;
    const tracks = [];
    let match;
    while ((match = rows.exec(html))) {
      const row = match[1];
      // The title links to the album. Only the store action identifies the track.
      const id = /purchase-modal(?:&#x2F;|\/)track(?:&#x2F;|\/)([1-9]\d{0,15})"/i.exec(row)?.[1];
      const title = /class="ListItem__title"[^>]*>([^<]+)</.exec(row)?.[1];
      const details = /class="ListItem__artists">([^<]+)</.exec(row)?.[1];
      if (!id || !title || !details) continue;
      const [artist, album = ""] = details.split("•");
      const cover = /src="(https:\/\/static\.qobuz\.com\/images\/covers\/[a-z0-9]+\/[a-z0-9]+\/[a-z0-9]+_\d+\.jpg)"/i.exec(row)?.[1];
      tracks.push({
        id, source: "qobuz", title: text(title), artist: text(artist), album: text(album), duration_sec: 0,
        cover_url: cover || null, isrc: null,
        extra: { track_view_url: "https://open.qobuz.com/track/" + id, downloadable: "0" },
      });
      if (tracks.length >= limit) break;
    }
    if (!tracks.length) throw new Error("Invalid Qobuz catalog response");
    return tracks;
  },

  getStream() { return null; },
};
