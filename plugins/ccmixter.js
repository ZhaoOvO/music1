const uploadId = /^[1-9]\d{0,12}$/;
const localMp3 = /^https:\/\/ccmixter\.org\/content\/[\w-]+\/[\w().-]+\.mp3$/i;

function duration(text) {
  if (!/^\d{1,4}(:[0-5]\d){1,2}$/.test(text)) return 0;
  return text.split(":").reduce((total, part) => total * 60 + Number(part), 0);
}

globalThis.plugin = {
  meta: { id: "ccmixter", name: "ccMixter", version: "1.0.0" },

  search(query, limit) {
    if (!query.trim() || limit <= 0) return [];
    // ccHost repeats the JSON in a response header; larger pages can hit the proxy's header limit.
    const params = { f: "json", dataview: "links_dl", search: query, limit: Math.min(limit, 6) };
    const response = host.http({ url: "https://ccmixter.org/api/query?" + host.qs(params), anonymous: true });
    if (response.status !== 200) {
      host.unavailable(response.status);
      return [];
    }
    const results = [];
    for (const item of JSON.parse(response.body)) {
      if (!uploadId.test(item?.upload_id) || !item.upload_name || !Array.isArray(item.files)) continue;
      const file = item.files.find(f => f && !f.file_is_remote && localMp3.test(f.download_url));
      if (!file) continue;
      results.push({
        id: String(item.upload_id), source: "ccmixter", title: item.upload_name, artist: item.user_name || "",
        album: "", duration_sec: duration(file.file_format_info?.ps), cover_url: null, isrc: null,
        extra: { download_url: file.download_url, downloadable: "1" },
      });
      if (results.length === params.limit) break;
    }
    return results;
  },

  getStream(track, quality) {
    const url = track.extra?.download_url;
    if (quality !== "standard" || !uploadId.test(track.id) || !localMp3.test(url)) return null;
    return { url, quality: "standard", ext: "mp3", resolved_from: "ccmixter" };
  },
};
