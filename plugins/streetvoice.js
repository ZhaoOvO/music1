globalThis.plugin = {
  meta: { id: "streetvoice", name: "街声", version: "1.0.0" },

  search(query, limit = 25) {
    if (!query.trim() || limit <= 0) return [];
    const max = Math.min(limit, 40);
    const response = host.http({
      url: "https://streetvoice.com/api/v5/search/?" + host.qs({ q: query, type: "song", limit: max }),
      anonymous: true, timeout_ms: 5000,
    });
    if (response.status !== 200) return [];
    const items = JSON.parse(response.body)?.results;
    if (!Array.isArray(items)) throw new Error("Invalid StreetVoice catalog response");
    const tracks = [];
    for (const item of items) {
      const username = item?.user?.username;
      if (item?.type !== "song" || !item.public || !item.enable || item.is_blocked || item.draft ||
          !/^[1-9]\d{0,14}$/.test(item.id) || !item.name || !username || !/^[\w-]+$/.test(username)) continue;
      const cover = item.image?.split("?", 1)[0];
      tracks.push({
        id: String(item.id), source: "streetvoice", title: item.name,
        artist: item.user.profile?.nickname || username, album: item.album?.name || "",
        duration_sec: item.length || 0,
        cover_url: /^https:\/\/akstatic\.streetvoice\.com\/(?:music_albums|song_covers|profile_images)\/[\w/-]+\.(?:jpe?g|png)$/i.test(cover) ? cover : null,
        extra: { downloadable: "0", track_view_url: `https://streetvoice.com/${username}/songs/${item.id}/` },
      });
      if (tracks.length >= max) break;
    }
    return tracks;
  },

  // Public playback is HLS, not a progressive audio file.
  getStream() { return null; },
};
