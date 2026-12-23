const headers = { Referer: "https://music.migu.cn/v5/", Origin: "https://music.migu.cn" };
const files = "https://d.musicapp.migu.cn";
const filePath = /^\/(?:data|prod)\/(?:[a-z0-9_-]+\/)*[a-z0-9_-]+(?:\.[a-z0-9]+)?$/i;
const contentId = /^\d{1,20}$/;
const copyrightId = /^[a-z0-9]{1,32}$/i;

function fetchData(path, listen = false) {
  const domains = listen ? ["c.musicapp", "app.c.nf"] : ["app.u.nf", "app.c.nf"];
  for (const domain of domains) {
    const resp = host.http({
      url: `https://${domain}.migu.cn${path}`, anonymous: true, timeout_ms: 3500,
      headers: listen ? { ...headers, channel: "0146951" } : headers,
    });
    if (!resp.status || resp.status >= 500) continue;
    if (resp.status !== 200) return null;
    const data = JSON.parse(resp.body);
    if (data.code != null && Number(data.code) !== 0) return host.unavailable(data.code);
    return data;
  }
  return null;
}

globalThis.plugin = {
  meta: { id: "migu", name: "咪咕音乐", version: "1.0.0" },

  search(query, limit) {
    const pageSize = Math.min(20, Number(limit) || 20);
    const songs = fetchData("/pc/resource/song/item/search/v1.0?" + host.qs({ text: query, pageNo: 1, pageSize }));
    if (!songs) return [];
    if (!Array.isArray(songs)) throw new Error("Invalid Migu catalog response");
    return songs.filter(s => typeof s?.contentId === "string" && contentId.test(s.contentId) &&
      copyrightId.test(s.copyrightId || "") && s.songName).slice(0, pageSize).map(s => {
      const formats = (s.audioFormats || []).filter(f => ["PQ", "HQ", "SQ"].includes(f.formatType) &&
        !f.showTagsNew?.includes("vip") && !f.showTags?.includes("vip"));
      const extra = { copyright_id: String(s.copyrightId), formats: formats.map(f => f.formatType).join(",") };
      const path = s.lrcUrl?.replace(/^https?:\/\/d\.musicapp\.migu\.cn/i, "");
      if (filePath.test(path)) extra.lrc_path = path;
      return {
        id: s.contentId, source: "migu", title: s.songName,
        artist: (s.singerList || []).map(a => a.name).filter(Boolean).join(" / "), album: s.album || "",
        duration_sec: Math.max(0, Math.round(Number(s.duration) || 0)),
        cover_url: filePath.test(s.img1) ? files + s.img1 : null,
        isrc: null, is_vip: s.showTags?.includes("vip") || Number(s.restrictType) === 1, extra,
      };
    });
  },

  getStream(track, quality) {
    const copyright = track.extra?.copyright_id;
    if (!contentId.test(track.id) || !copyrightId.test(copyright || "")) return null;
    const formats = (track.extra.formats || "").split(",");
    const toneFlag = { standard: "PQ", high: "HQ", lossless: "SQ" }[quality];
    if (!toneFlag || (toneFlag !== "PQ" && !formats.includes(toneFlag))) return null;
    const reply = fetchData("/MIGUM2.0/v2.1/content/listen-url?" + host.qs({
      contentId: track.id, copyrightId: copyright, resourceType: 2, netType: "01", toneFlag, scene: "",
    }), true);
    const info = reply?.data;
    if (!info) return null;
    if (info.cannotCode && Number(info.cannotCode) !== 0) return host.unavailable(info.cannotCode);
    if (host.isPreview(reply) || host.isPreview(info) || info.auditionsLength > 0 || info.auditionsStartTime > 0) {
      return host.previewOnly();
    }
    const song = info.songItem;
    if (song?.validStatus === false || song?.materialValidStatus === false ||
        (song?.contentId && song.contentId !== track.id)) return null;
    if (!/^https?:\/\/(?:[a-z0-9-]+\.)+migu\.cn\/[^\s\\]+$/i.test(info.url)) return null;
    const url = info.url.replace(/^http:/i, "https:");
    const format = info.formatType || info.audioFormatType;
    const ext = url.match(/\.(mp3|flac|m4a|aac)(?:\?|$)/i)?.[1].toLowerCase() || (format === "SQ" ? "flac" : "mp3");
    return {
      url, headers, ext, resolved_from: "migu",
      quality: ext === "flac" ? "lossless" : format === "HQ" ? "high" : "standard",
    };
  },

  getLyric(track) {
    const path = track.extra?.lrc_path;
    if (!filePath.test(path)) return { lrc: "" };
    const resp = host.http({ url: files + path, headers, anonymous: true, timeout_ms: 3500 });
    return { lrc: resp.status === 200 && /\[\d+:\d+|\[\d+,\d+\]<\d+,\d+,\d+>/.test(resp.body) ? resp.body : "" };
  },
};
