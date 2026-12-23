const site = "https://opengameart.org/";
const slug = /^[a-z0-9][a-z0-9_-]{0,190}$/i;
const audio = /^https:\/\/opengameart\.org\/sites\/default\/files\/(?:[\w().!,'~-]|%(?!2f|5c|25|00)[\da-f]{2})+\.(mp3|ogg|flac|wav)$/i;

function page(path) {
  const response = host.http({ url: site + path, anonymous: true, timeout_ms: 5000 });
  return response.status === 200 ? response.body : host.unavailable(response.status);
}

globalThis.plugin = {
  meta: { id: "opengameart", name: "OpenGameArt", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const html = page("art-search-advanced?" + host.qs({ keys: query, "field_art_type_tid[]": 12 }));
    if (!html) return [];
    const tracks = [];
    const results = /<span class="art-preview-title">\s*<a href="\/content\/([^"]+)">([^<]+)<\/a>/g;
    for (const [, id, text] of html.matchAll(results)) {
      if (!slug.test(id)) continue;
      const title = text.replace(/&#0*39;/g, "'").replace(/&quot;/g, '"').replace(/&lt;/g, "<")
        .replace(/&gt;/g, ">").replace(/&amp;/g, "&").trim();
      if (!title) continue;
      tracks.push({
        id, source: "opengameart", title, artist: "", album: "", duration_sec: 0,
        cover_url: null, isrc: null, extra: { downloadable: "1" },
      });
      if (tracks.length >= limit) break;
    }
    return tracks;
  },

  getStream(track, quality) {
    if (quality !== "standard" || !slug.test(track.id || "")) return null;
    const html = page("content/" + track.id);
    if (!html) return null;
    // The search player can be an excerpt. Only use actual downloadable attachments.
    const start = html.indexOf("field-name-field-art-files");
    if (start >= 0) {
      const files = html.slice(start).split('<ul class="links inline">', 1)[0];
      for (const [, url] of files.matchAll(/<a href="([^"]+)"[^>]*\sdownload="/g)) {
        const match = audio.exec(url);
        if (match) return { url, quality, ext: match[1].toLowerCase(), resolved_from: "opengameart" };
      }
    }
    return /data-mp3-url=['"]https:\/\/opengameart\.org\/sites\/default\/files\//.test(html) ? host.previewOnly() : null;
  },
};
