globalThis.plugin = {
  meta: { id: "bodian", name: "波点音乐", version: "1.0.0" },

  search(query, limit = 25) {
    if (limit <= 0) return [];
    const share = /^https:\/\/h5app\.kuwo\.cn\/m\/bodian\/playMusic\.html\?([^#\s]+)(?:#\S*)?$/.exec(query.trim());
    const id = share && /(?:^|&)musicId=([1-9]\d{0,14})(?:&|$)/.exec(share[1])?.[1];
    if (!id) return [];
    // Bodian shares use Kuwo recording IDs. Never forward the sharer's uid or other parameters.
    const response = host.http({
      url: "https://musicpay.kuwo.cn/music.pay?op=query&action=play&ids=" + id,
      anonymous: true, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const result = JSON.parse(response.body);
    if (result.errorcode) {
      host.unavailable(result.errorcode);
      return [];
    }
    const song = result.songs?.[0];
    if (!song?.name || String(song.id) !== id) return [];
    const cover = song.albumPic?.replace(/^http:/, "https:");
    return [{
      id, source: "bodian", title: song.name, artist: song.artist || "", album: song.album || "",
      duration_sec: song.duration || 0,
      cover_url: /^https:\/\/img\d+\.kuwo\.cn\/star\/albumcover\/[\w/-]+\.jpg$/.test(cover) ? cover : null,
      extra: { downloadable: "0", track_view_url: "https://h5app.kuwo.cn/m/bodian/playMusic.html?musicId=" + id },
    }];
  },

  getStream() { return null; },
};
