// Apple Music Discovery & Catalog Plugin (Global Top 100 Charts, Playlists, Albums & iTunes Search)

const REGIONS = [
  { id: "chart:cn", store: "cn", name: "Apple Music 中国大陆 Top 50" },
  { id: "chart:us", store: "us", name: "Apple Music 美国 Top 50" },
  { id: "chart:jp", store: "jp", name: "Apple Music 日本 Top 50" },
  { id: "chart:kr", store: "kr", name: "Apple Music 韩国 Top 50" },
  { id: "chart:hk", store: "hk", name: "Apple Music 中国香港 Top 50" },
  { id: "chart:tw", store: "tw", name: "Apple Music 中国台湾 Top 50" },
  { id: "chart:gb", store: "gb", name: "Apple Music 英国 Top 50" },
];

function hiResCover(url) {
  if (!url) return null;
  return String(url)
    .replace(/\/\d+x\d+(bb|cc|sr|SC\.[a-z0-9]+)/i, "/600x600bb")
    .replace("{w}x{h}", "600x600").replace("{f}", "jpg");
}

function mapItunesTrack(item) {
  return {
    id: String(item.trackId),
    source: "apple",
    title: (item.trackName || "").replace(/&amp;/g, "&"),
    artist: (item.artistName || "").replace(/&amp;/g, "&"),
    album: (item.collectionName || "").replace(/&amp;/g, "&"),
    duration_sec: Math.round((item.trackTimeMillis || 0) / 1000),
    cover_url: hiResCover(item.artworkUrl100),
    isrc: item.isrc || null,
    is_vip: false,
    extra: {
      preview_url: item.previewUrl || "",
      track_view_url: item.trackViewUrl || "",
      collection_id: String(item.collectionId || ""),
    },
  };
}

function lookupBatch(ids, store) {
  if (!ids.length) return {};
  const url =
    "https://itunes.apple.com/lookup?id=" +
    encodeURIComponent(ids.slice(0, 100).join(",")) +
    "&country=" +
    encodeURIComponent(store || "cn");
  const resp = host.http({ url });
  if (resp.status !== 200) return {};
  try {
    const data = JSON.parse(resp.body);
    const map = {};
    for (const r of data.results || []) {
      if (r.trackId) map[String(r.trackId)] = r;
    }
    return map;
  } catch (_) {
    return {};
  }
}

function webSongs(term, store) {
  const page = host.http({
    url: `https://music.apple.com/${store}/search?` + host.qs({ term }),
    anonymous: true, timeout_ms: 3000,
  });
  if (page.status !== 200) return null;
  const script = page.body.match(/<script[^>]*id="serialized-server-data"[^>]*>([\s\S]*?)<\/script>/i);
  if (!script) return null;
  const sections = JSON.parse(script[1]).data?.[0]?.data?.sections;
  if (!Array.isArray(sections)) return null;
  const items = sections.find(s => s.itemKind === "trackLockup")?.items || [];
  return items.filter(i => i.contentDescriptor?.kind === "song" && i.contentDescriptor.identifiers?.storeAdamID && i.title)
    .map(i => mapItunesTrack({
      trackId: i.contentDescriptor.identifiers.storeAdamID,
      trackName: i.title,
      artistName: i.subtitleLinks?.map(link => link.title).filter(Boolean).join(" / "),
      collectionName: i.tertiaryLinks?.[0]?.title,
      trackViewUrl: i.contentDescriptor.url,
      artworkUrl100: i.artwork?.dictionary?.url,
    }));
}

globalThis.plugin = {
  meta: {
    id: "apple",
    name: "Apple Music",
    version: "1.1.0",
    supports_qr_login: false,
    supports_toplists: true,
  },

  search(query, limit) {
    const max = Math.min(Number(limit) || 25, 50);
    let valid = false;
    for (const store of ["cn", "us"]) {
      const resp = host.http({
        url: "https://itunes.apple.com/search?" + host.qs({
          term: query, media: "music", entity: "song", limit: max, country: store.toUpperCase(),
        }),
        anonymous: true, timeout_ms: 1800,
      });
      if (resp.status === 200) {
        let results;
        try { results = JSON.parse(resp.body).results; } catch (_) {}
        if (Array.isArray(results)) {
          valid = true;
          const hits = results.filter(i => i.trackId && i.trackName);
          if (hits.length) return hits.slice(0, max).map(mapItunesTrack);
        }
      }
      const songs = webSongs(query, store);
      if (songs) {
        valid = true;
        if (songs.length) return songs.slice(0, max);
      }
    }
    if (valid) host.httpStatus = 200;
    else if (host.httpStatus === 200) throw new Error("Invalid Apple Music catalog response");
    return [];
  },

  getStream(track) {
    // Apple Music acts primarily as an overseas discovery & metadata source;
    // aggregator seamlessly resolves full lossless/high streams from Alist/VIP/Domestic sources.
    // Returns null by default so failover triggers full-length matching rather than playing a 30s preview.
    void track;
    return null;
  },

  getLyric() {
    return { lrc: "", trans_lrc: null, roma_lrc: null };
  },

  getTopLists() {
    return REGIONS.map((r) => ({
      id: r.id,
      source: "apple",
      name: r.name,
      cover_url: null,
      update_frequency: "每日更新",
    }));
  },

  getPlaylistDetail(idOrUrl) {
    const input = String(idOrUrl || "").trim();

    if (input.startsWith("chart:")) {
      const store = input.split(":")[1] || "cn";
      const reg = REGIONS.find((r) => r.store === store) || {
        name: "Apple Music Top 50 (" + store.toUpperCase() + ")",
      };
      const rssUrl =
        "https://rss.applemarketingtools.com/api/v2/" +
        store +
        "/music/most-played/50/songs.json";
      const resp = host.http({ url: rssUrl });
      if (resp.status !== 200) {
        throw new Error("Apple Music 榜单拉取失败: HTTP " + resp.status);
      }
      const feed = (JSON.parse(resp.body) || {}).feed || {};
      const rawItems = feed.results || [];
      const enriched = lookupBatch(
        rawItems.map((i) => String(i.id)),
        store
      );
      const tracks = rawItems.map((item) => {
        const hit = enriched[String(item.id)];
        if (hit) return mapItunesTrack(hit);
        return {
          id: String(item.id),
          source: "apple",
          title: item.name || "",
          artist: item.artistName || "",
          album: "",
          duration_sec: 0,
          cover_url: hiResCover(item.artworkUrl100),
          isrc: null,
          is_vip: false,
          extra: { track_view_url: item.url || "" },
        };
      });
      return {
        id: input,
        source: "apple",
        name: feed.title || reg.name,
        description: "点击任意曲目自动无感匹配本地网盘或国内无损音源播放",
        cover_url: tracks.length ? tracks[0].cover_url : null,
        creator: "Apple Music",
        track_count: tracks.length,
        tracks,
      };
    }

    // Parse Apple Music Album link: https://music.apple.com/cn/album/xxx/123456789
    const albumMatch = input.match(/music\.apple\.com\/([a-z]{2})\/album\/[^/]*\/(\d+)/i) ||
      input.match(/music\.apple\.com\/([a-z]{2})\/album\/(\d+)/i);
    if (albumMatch) {
      const store = albumMatch[1];
      const albumId = albumMatch[2];
      const url =
        "https://itunes.apple.com/lookup?id=" +
        albumId +
        "&entity=song&country=" +
        store;
      const resp = host.http({ url });
      const results = (JSON.parse(resp.body || "{}").results || []);
      const col = results.find((r) => r.wrapperType === "collection") || {};
      const tracks = results
        .filter((r) => r.wrapperType === "track" && r.trackId)
        .map(mapItunesTrack);
      return {
        id: "album:" + albumId,
        source: "apple",
        name: col.collectionName || "Apple Music 专辑",
        description: col.artistName || null,
        cover_url: hiResCover(col.artworkUrl100),
        creator: col.artistName || "Apple Music",
        track_count: tracks.length,
        tracks,
      };
    }

    // Parse Apple Music Playlist share page via embedded serialized-server-data JSON
    if (/^https:\/\/music\.apple\.com\//i.test(input) && input.includes("/playlist/")) {
      const resp = host.http({ url: input, anonymous: true });
      const titleMatch = resp.body.match(/<title>([^<]+)<\/title>/i);
      const pageTitle = titleMatch
        ? titleMatch[1].replace(/\s*[-–—]\s*Apple Music.*$/i, "").trim()
        : "Apple Music 歌单";

      const tracks = [];
      const ldMatch = resp.body.match(
        /<script[^>]*id="serialized-server-data"[^>]*>([\s\S]*?)<\/script>/i
      );
      if (ldMatch) {
        try {
          const jsonText = ldMatch[1];
          const songRegex =
            /"title"\s*:\s*"([^"]+)"[\s\S]{0,400}?"artistName"\s*:\s*"([^"]+)"/g;
          let m;
          let idx = 0;
          const seen = {};
          while ((m = songRegex.exec(jsonText)) !== null && idx < 150) {
            const title = m[1];
            const artist = m[2];
            const dedup = title + "|" + artist;
            if (!seen[dedup]) {
              seen[dedup] = true;
              idx += 1;
              tracks.push({
                id: "pltrack_" + idx + "_" + host.md5(dedup).slice(0, 8),
                source: "apple",
                title,
                artist,
                album: "",
                duration_sec: 0,
                cover_url: null,
                isrc: null,
                is_vip: false,
                extra: {},
              });
            }
          }
        } catch (_) {}
      }
      return {
        id: "url:" + host.md5(input).slice(0, 10),
        source: "apple",
        name: pageTitle,
        description: input,
        cover_url: null,
        creator: "Apple Music",
        track_count: tracks.length,
        tracks,
      };
    }

    throw new Error("暂不支持该 Apple Music 链接格式: " + input);
  },
};
