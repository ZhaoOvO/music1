// Qishui public catalog, song details and share pages.
function parseData(text) {
  if (!text) return null;
  const data = text.match(/_ROUTER_DATA\s*=\s*(\{[\s\S]*?\});?\s*(?:function\b|<\/script>)/i)?.[1] || text;
  try {
    // Numeric song IDs exceed Number.MAX_SAFE_INTEGER.
    return JSON.parse(data.replace(/("(?:id|track_id|trackId)"\s*:\s*)(\d{16,})(?=\s*[,}])/g, '$1"$2"'));
  } catch (_) { return null; }
}

function coverUrl(cover) {
  if (typeof cover === "string") return cover;
  if (cover?.uri && cover.urls?.length) return cover.urls[0] + cover.uri + "~c5_375x375.jpg";
  return cover?.url_list?.[0] || null;
}

function mapTracks(list) {
  return list.filter(t => t?.id && t.name).map(t => ({
    id: String(t.id), source: "qishui", title: t.name,
    artist: (t.artists || []).map(a => a.name).filter(Boolean).join(" / "),
    album: t.album?.name || "",
    duration_sec: Math.max(0, Math.round((Number(t.duration) || 0) / 1000)),
    cover_url: coverUrl(t.album?.url_cover || t.cover_url), isrc: null,
    is_vip: !!t.label_info?.only_vip_playable || Number(t.is_vip) === 1,
    extra: { track_id: String(t.id) },
  }));
}

function share(kind, id, timeout_ms) {
  const resp = host.http({ url: `https://www.qishui.com/share/${kind}?${kind}_id=` + encodeURIComponent(id), timeout_ms });
  if (resp.status !== 200) return null;
  const data = parseData(resp.body);
  return data?.loaderData?.[kind + "_page"] || data?.[kind + "_page"];
}

function audioOf(track) {
  return share("track", track.extra?.track_id || track.id)?.audioWithLyricsOption;
}

globalThis.plugin = {
  meta: {
    id: "qishui", name: "汽水音乐", version: "1.3.0",
    supports_qr_login: false, supports_toplists: false,
  },

  search(query, limit) {
    const max = Number(limit) || 20;
    const api = "https://api.qishui.com/luna/";
    const response = host.http({
      url: api + "search/track?" + host.qs({ q: query, cursor: 0, count: max, aid: 386088 }),
      timeout_ms: 1800,
    });
    const catalog = parseData(response.body);
    const group = catalog?.result_groups?.find(g => g.id === "tracks");
    if (group?.data?.length) return mapTracks(group.data.map(d => d.entity?.track)).slice(0, max);

    // The public search endpoint sometimes returns HTTP 200 with an empty body.
    // Suggestions contain IDs and display hints, not the actual song/artist credits.
    const resp = host.http({ url: api + "sug?" + host.qs({ q: query, aid: 386088 }), anonymous: true, timeout_ms: 2500 });
    if (resp.status !== 200) return [];
    const data = parseData(resp.body);
    if (data?.status_code) { host.unavailable(data.status_code); return []; }
    if (!data?.sugs && !data?.status_info) throw new Error("Invalid Qishui response");
    const suggestions = data.sugs || [];
    const normalize = s => s.toLowerCase().replace(/\s+/g, "");
    const term = normalize(query);
    const ids = new Set(suggestions.filter(s => s.content_type === "track").map(s => s.entity?.track?.id).filter(Boolean));
    const playlist = suggestions.find(s => s.content_type === "playlist" && s.entity?.playlist?.id);
    // Artist results often contain only a playlist and an unrelated cover suggestion.
    const deadline = Date.now() + 5100;
    if (playlist && (!ids.size || suggestions.some(s => s.content_type === "artist" && normalize(s.suggestion || "") === term))) {
      const page = share("playlist", playlist.entity.playlist.id, 4500);
      const hits = mapTracks((page?.medias || []).map(m => m.entity?.track))
        .filter(t => normalize(t.artist).includes(term) || normalize(t.title).includes(term));
      if (hits.length) return hits.slice(0, max);
    }
    const tracks = [];
    for (const id of [...ids].slice(0, Math.min(max, 3))) {
      const remaining = deadline - Date.now();
      if (remaining <= 0) break;
      const detail = host.http({ url: api + "h5/seo_track?" + host.qs({ track_id: id, device_platform: "web" }), anonymous: true, timeout_ms: Math.min(remaining, 2000) });
      const track = parseData(detail.body)?.seo_track?.track;
      if (track?.name && String(track.id) === String(id)) tracks.push(track);
    }
    if (ids.size && !tracks.length && host.httpStatus === 200) throw new Error("Missing Qishui song details");
    return mapTracks(tracks);
  },

  getStream(track) {
    const audio = audioOf(track);
    if (!audio || audio.hasCopyright === false) return null;
    const info = audio.trackInfo;
    const range = info?.playable_range;
    if (host.isPreview(audio) || host.isPreview(info) || range?.start > 0 ||
        (info?.duration && range?.duration < info.duration - 1000) ||
        audio.previewStart > 0 || (audio.offsetDuration > 0 && audio.offsetDuration < audio.duration - 1)) return host.previewOnly();
    const url = audio.url || audio.play_url || audio.playUrl;
    const key = audio.spade_a_hex || audio.aes_key_hex || null;
    if (!url || (audio.encrypt && !key)) return null;
    const ext = String(audio.format || url.match(/\.(m4a|mp3|flac|aac)(?:\?|$)/i)?.[1] || "m4a").toLowerCase();
    const kbps = host.kbps(audio.bitrate || audio.bit_rate);
    const quality = ext === "flac" ? (audio.quality === "hires" ? "hires" : "lossless")
      : (kbps > 128 || (!kbps && audio.quality === "high") ? "high" : "standard");
    return { url, headers: { Referer: "https://www.qishui.com/" }, quality, ext, aes_key_hex: key, resolved_from: "qishui" };
  },

  getLyric(track) {
    const lines = (audioOf(track)?.lyrics?.sentences || []).map(s => {
      const ms = Math.round(Number(s.startMs || 0));
      const minutes = String(Math.floor(ms / 60000)).padStart(2, "0");
      const seconds = (ms % 60000 / 1000).toFixed(3).padStart(6, "0");
      const stamp = `[${minutes}:${seconds}]`;
      const words = s.words;
      if (Array.isArray(words) && words.length > 1 && words.every((w, i) =>
        typeof w?.text === "string" && Number.isSafeInteger(w.startMs) && Number.isSafeInteger(w.endMs) &&
        w.startMs >= (i ? words[i - 1].startMs : ms) && w.endMs > w.startMs &&
        (s.endMs == null || w.endMs <= s.endMs)
      ) && words.map(w => w.text).join("") === s.text) {
        return stamp + words.map(w => `<${w.startMs - ms},${w.endMs - w.startMs},0>${w.text}`).join("");
      }
      return stamp + (s.text || "");
    });
    return { lrc: lines.join("\n"), trans_lrc: null, roma_lrc: null };
  },

  getPlaylistDetail(idOrUrl) {
    const raw = String(idOrUrl || "").trim();
    const trackId = raw.match(/[?&]track_id=(\d+)/)?.[1];
    const id = trackId || raw.match(/[?&]playlist_id=(\d+)/)?.[1] || raw.match(/^\d+$/)?.[0];
    if (!id) throw new Error("请使用包含 track_id 或 playlist_id 的汽水分享链接");
    const page = share(trackId ? "track" : "playlist", id);
    const info = page?.playlistInfo;
    const tracks = mapTracks(trackId ? [page?.audioWithLyricsOption?.trackInfo] : (page?.medias || []).map(m => m.entity?.track));
    if (!tracks.length) throw new Error("汽水分享页未返回歌曲");
    return {
      id, source: "qishui", name: info?.title || tracks[0].title,
      description: info?.description || null, cover_url: coverUrl(info?.url_cover) || tracks[0].cover_url,
      creator: info?.owner?.nickname || "汽水音乐", track_count: tracks.length, tracks,
    };
  },
};
