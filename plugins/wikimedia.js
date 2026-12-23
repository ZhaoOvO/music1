const headers = { "User-Agent": "Music1/1.0 (desktop player; Wikimedia Commons audio search)" };
const pageId = /^[1-9]\d{0,12}$/;
const media = /^https:\/\/upload\.wikimedia\.org\/wikipedia\/commons\/(?:transcoded\/)?[\da-f]\/[\da-f]{2}\/(?!\.)((?:[\w().!,'~-]|%(?!2e|2f|5c|25|00)[\da-f]{2})+)(?:\/\1)?\.(mp3|flac|wav)$/i;

function plainText(html) {
  return String(html || "").replace(/<[^>]*>/g, "").replace(/&nbsp;/g, " ").replace(/&#0*39;/g, "'")
    .replace(/&quot;/g, '"').replace(/&amp;/g, "&").replace(/\s+/g, " ").trim();
}

globalThis.plugin = {
  meta: { id: "wikimedia", name: "Wikimedia Commons", version: "1.0.0" },

  search(query, limit = 25) {
    const term = query.replace(/["\\]/g, " ").trim();
    if (!term || limit <= 0) return [];
    const params = {
      action: "query", format: "json", formatversion: 2, generator: "search", gsrnamespace: 6,
      gsrsearch: `intitle:"${term}" filetype:audio`, gsrlimit: Math.min(limit, 50),
      prop: "videoinfo", viprop: "url|mime|derivatives|size|extmetadata",
    };
    const response = host.http({
      url: "https://commons.wikimedia.org/w/api.php?" + host.qs(params), headers, anonymous: true, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const data = JSON.parse(response.body);
    if (data.error) throw new Error("Wikimedia Commons search failed: " + data.error.code);
    const tracks = [];
    for (const page of (data.query?.pages || []).sort((a, b) => a.index - b.index)) {
      const info = page.videoinfo?.[0];
      if (page.ns !== 6 || !pageId.test(page.pageid) || !info || info.width || info.height) continue;
      // Ogg on Commons can contain Opus, which the player cannot decode. Prefer the public MP3 transcode.
      const file = info.derivatives?.find(d => d.type === "audio/mpeg" && media.test(d.src));
      const url = file?.src || info.url?.replace(/\?utm_source=[^#]*$/, "");
      if (!media.test(url)) continue;
      const meta = info.extmetadata;
      tracks.push({
        id: String(page.pageid), source: "wikimedia", title: page.title.replace(/^File:/, "").replace(/\.[^.]+$/, ""),
        artist: plainText(meta?.Artist?.value), album: "", duration_sec: Math.max(0, Math.round(info.duration) || 0),
        cover_url: null, isrc: null,
        extra: { downloadable: "1", download_url: url, license: plainText(meta?.LicenseShortName?.value) },
      });
      if (tracks.length >= limit) break;
    }
    return tracks;
  },

  getStream(track, quality) {
    if (quality !== "standard" || !pageId.test(track.id)) return null;
    const url = track.extra?.download_url;
    const match = media.exec(url);
    return match ? { url, quality, headers, ext: match[2].toLowerCase(), resolved_from: "wikimedia" } : null;
  },
};
