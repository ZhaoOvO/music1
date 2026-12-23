globalThis.plugin = {
  meta: { id: "moov", name: "MOOV 香港", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const count = Math.min(limit, 40);
    const response = host.http({
      url: "https://search-hk.moov-music.com/search/api/search/search?" +
        host.qs({ value: query, type: "product", from: 0, count }),
      anonymous: true, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const result = JSON.parse(response.body);
    if (result?.resultCode != null && Number(result.resultCode) !== 0) {
      host.unavailable(result.resultCode);
      return [];
    }
    const items = result?.dataObject?.primarySearch;
    if (!Array.isArray(items)) throw new Error("Invalid MOOV catalog response");
    const tracks = [];
    for (const item of items) {
      if (item?.productType !== "AUDIO" || !/^[A-Z0-9]{8,24}$/.test(item.productId) || !item.productTitle) continue;
      tracks.push({
        id: String(item.productId), source: "moov", title: item.productTitle,
        artist: item.artist || "", album: item.albumTitle || "", duration_sec: 0,
        cover_url: /^https:\/\/images\.sysapi\.mtg\.now\.com\/mposter\/album\/l\/[A-Z0-9]+_l\.jpg$/.test(item.image) ? item.image : null,
        extra: { downloadable: "0", track_view_url: "https://moov.hk/share/appshare.jsp?pageid=121&profileId=" + item.productId },
      });
      if (tracks.length >= count) break;
    }
    return tracks;
  },

  getStream() { return null; },
};
