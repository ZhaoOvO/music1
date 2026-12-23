const programId = /^[1-9]\d{0,14}$/;
const artwork = /^https?:\/\/(?:pic|upload-up)\.qtfm\.cn\/(?:[\w-]+\/)+[\w-]+(?:\.(?:jpe?g|png|webp))?(?:!\d+)?$/;

globalThis.plugin = {
  meta: { id: "qingting", name: "蜻蜓 FM", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const pagesize = Math.min(limit, 50);
    const response = host.http({
      url: "https://search.qingting.fm/v3/search?" + host.qs({ categoryid: 0, k: query, page: 1, pagesize, include: "program" }),
      anonymous: true, timeout_ms: 5000, follow_redirects: false,
    });
    if (response.status !== 200) return [];
    const result = JSON.parse(response.body);
    if (result.errcode) {
      host.unavailable(result.errcode);
      return [];
    }
    const docs = result.data?.data?.docs;
    if (!Array.isArray(docs)) throw new Error("Invalid Qingting search response");
    const tracks = [];
    for (const item of docs) {
      if (item?.type !== "program_ondemand" || item.parent_type !== "channel" || typeof item.title !== "string" || !item.title.trim()) continue;
      if (!Number.isSafeInteger(item.parent_id) || !programId.test(item.parent_id) || !Number.isSafeInteger(item.id) || !programId.test(item.id)) continue;
      tracks.push({
        id: item.parent_id + "_" + item.id, source: "qingting", title: item.title,
        artist: "", album: /^来自专辑《(.+)》$/.exec(item.description)?.[1] || "", duration_sec: 0,
        cover_url: typeof item.cover === "string" && artwork.test(item.cover) ? item.cover.replace(/^http:/, "https:") : null,
        isrc: null,
        extra: {
          track_view_url: "https://www.qtfm.cn/channels/" + item.parent_id + "/programs/" + item.id + "/",
          downloadable: "0",
        },
      });
      if (tracks.length >= pagesize) break;
    }
    return tracks;
  },

  // Qingting's player requires signed requests; open the official program page instead.
  getStream() { return null; },
};
