// FMA disallows search scraping and hotlinking. Use its Internet Archive collection instead.
const archive = "https://archive.org/";
const itemId = /^[a-z0-9_-][\w.-]{0,99}$/i;
const mp3 = /^[\w().-]{1,240}\.mp3$/i;
const license = /^https?:\/\/creativecommons\.org\/(?:licenses\/by(?:-nc)?(?:-sa|-nd)?|publicdomain\/(?:zero|mark))\/\d\.\d(?:\/[a-z-]+)?\/?$/i;

function request(path) {
  const response = host.http({ url: archive + path, anonymous: true, timeout_ms: 5000 });
  if (response.status !== 200) return host.unavailable(response.status);
  const data = JSON.parse(response.body);
  if (data.error) throw new Error("Internet Archive request failed");
  return data;
}

globalThis.plugin = {
  meta: { id: "fma", name: "Free Music Archive (Internet Archive)", version: "1.0.0" },

  search(query, limit = 25) {
    const term = query.replace(/["\\]/g, " ").trim();
    if (!term || limit <= 0) return [];
    // Search indexes releases. Bound the number of serial metadata requests for individual songs.
    const data = request("advancedsearch.php?" + host.qs({
      q: `collection:freemusicarchive AND format:"VBR MP3" AND licenseurl:* AND (title:"${term}" OR creator:"${term}")`,
      "fl[]": "identifier", "sort[]": "downloads desc", rows: 2, output: "json",
    }));
    if (!data) return [];
    const tracks = [];
    for (const { identifier } of data.response.docs.slice(0, 2)) {
      if (typeof identifier !== "string" || !itemId.test(identifier)) continue;
      const item = request("metadata/" + identifier);
      const info = item?.metadata;
      if (info?.identifier !== identifier || info["access-restricted-item"] || !license.test(info.licenseurl)
          || ![info.collection].flat().includes("freemusicarchive")) continue;
      for (const file of item.files) {
        if (file.source !== "original" || file.private || !mp3.test(file.name) || !file.title) continue;
        tracks.push({
          id: identifier + "/" + file.name, source: "fma", title: String(file.title),
          artist: String(file.artist || info.creator || ""), album: String(file.album || info.title || ""),
          duration_sec: Math.max(0, Math.round(file.length) || 0),
          cover_url: archive + "services/img/" + identifier, isrc: null,
          extra: { downloadable: "1", license: String(info.licenseurl) },
        });
        if (tracks.length >= limit) return tracks;
      }
    }
    return tracks;
  },

  getStream(track, quality) {
    if (quality !== "standard" || typeof track.id !== "string") return null;
    const parts = track.id.split("/");
    if (parts.length !== 2 || !itemId.test(parts[0]) || !mp3.test(parts[1])) return null;
    return { url: archive + "download/" + track.id, quality, ext: "mp3", resolved_from: "fma" };
  },
};
