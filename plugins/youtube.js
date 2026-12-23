const videoId = /^[\w-]{11}$/;
const watch = "https://www.youtube.com/watch?v=";
function track(id, title, channel) {
  return {
    id, source: "youtube", title, artist: channel.replace(/ - Topic$/, ""), album: "", duration_sec: 0,
    cover_url: `https://i.ytimg.com/vi/${id}/hqdefault.jpg`, isrc: null,
    extra: { track_view_url: watch + id },
  };
}
function text(s) {
  return s.replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&amp;/g, "&");
}
globalThis.plugin = {
  meta: { id: "youtube", name: "YouTube 音乐", version: "1.0.0" },
  search(query, limit = 20) {
    if (!query.trim() || limit <= 0) return [];
    const opts = { anonymous: true, follow_redirects: false, timeout_ms: 5000 };
    if (/^https?:/i.test(query)) {
      const id = query.match(/^https:\/\/(?:(?:(?:www|music|m)\.)?youtube\.com\/watch\?(?:[^#&\s]+&)*v=|youtu\.be\/)([\w-]{11})(?:[?&#]|$)/i)?.[1];
      if (!id) return [];
      const response = host.http({ ...opts, url: "https://www.youtube.com/oembed?" + host.qs({ url: watch + id, format: "json" }) });
      if (response.status !== 200) return [];
      const info = JSON.parse(response.body);
      return info.type === "video" && info.title && info.author_name ? [track(id, info.title, info.author_name)] : [];
    }
    const key = host.cookie().trim();
    if (!/^[\w-]{20,100}$/.test(key)) { host.verificationRequired = true; return []; }
    const response = host.http({ ...opts,
      url: "https://youtube.googleapis.com/youtube/v3/search?" + host.qs({
        part: "snippet", type: "video", videoCategoryId: 10, q: query, maxResults: Math.min(limit, 50),
      }), headers: { "X-Goog-Api-Key": key },
    });
    if (response.status !== 200) return [];
    const { items } = JSON.parse(response.body);
    if (!Array.isArray(items)) throw new Error("Invalid YouTube search response");
    return items.filter(t => videoId.test(t?.id?.videoId || "") && t.snippet?.title && t.snippet.channelTitle)
      .slice(0, limit).map(t => track(t.id.videoId, text(t.snippet.title), text(t.snippet.channelTitle)));
  },
};
