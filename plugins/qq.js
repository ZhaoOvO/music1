// QQ Music: public catalog, VKey streams, synchronized lyrics and playlists.

const SONG_ERROR = "[用户提示]未能读取单曲，歌曲或视频可能已下架或需要登录";
const LIST_ERROR = "[用户提示]未能读取歌单或专辑，请检查链接、访问权限或稍后重试";
const CHART_ERROR = "[用户提示]未能读取榜单，请稍后重试";

function qqLink(raw) {
  const match = raw.match(/^https?:\/\/(?:i\.)?y\.qq\.com\/(?:(?:n\/(?:ryqq(?:_v2)?|yqq)\/)?(song(?:Detail)?|album(?:Detail)?|playlist|toplist)(?:\/([a-z0-9]+)(?:\.html)?)?|v8\/(playsong)\.html|n2\/m\/share\/details\/(song|taoge|album)\.html)\/?(?:\?([^#\s]*))?(?:#[^\s]*)?$/i);
  if (!match) return;
  const kind = (match[1] || match[3] || match[4]).toLowerCase().replace(/detail$|^play(?=song)/, "");
  const param = kind === "song" ? /(?:^|&)(?:songmid|songid|id)=([a-z0-9]+)(?:&|$)/i
    : kind === "album" ? /(?:^|&)(?:albummid|albumid|id)=([a-z0-9]+)(?:&|$)/i
    : /(?:^|&)id=([1-9]\d*)(?:&|$)/;
  const id = match[2] || match[5]?.match(param)?.[1];
  if (id && (kind === "song" || kind === "album" || /^[1-9]\d*$/.test(id))) return { kind, id };
}

function extractUin(cookie) {
  if (!cookie) return "0";
  const music = cookie.match(/(?:^|;\s*)qqmusic_uin=o?(\d+)/i);
  const fallback = cookie.match(/(?:^|;\s*)(?:uin|wxuin)=o?(\d+)/i);
  return music?.[1] || fallback?.[1] || "0";
}

function session() {
  const cookie = host.cookie() || "";
  const uin = extractUin(cookie);
  const authst = cookie.match(/(?:^|;\s*)(?:qqmusic_key|qm_keyst|qqmusic_key_v2)=([^;\s]+)/i)?.[1];
  const loginType = Number(cookie.match(/(?:^|;\s*)login_type=(\d+)/i)?.[1] || 1);
  return { uin, format: "json", ct: 24, cv: 0, authst, tmeLoginType: authst ? loginType : undefined };
}

function musicu(payload) {
  const resp = host.http({
    url: "https://u.y.qq.com/cgi-bin/musicu.fcg",
    method: "POST",
    follow_redirects: false,
    timeout_ms: 4500,
    headers: {
      "Content-Type": "application/json",
      Referer: "https://y.qq.com/",
      Origin: "https://y.qq.com",
    },
    body: JSON.stringify(payload),
  });
  if (resp.status !== 200 || !resp.body) return {};
  try {
    return JSON.parse(resp.body);
  } catch (_) {
    return {};
  }
}

function checkedData(result, key, error) {
  const part = result?.[key];
  if (Number(result?.code) || Number(part?.code) || !part?.data) throw new Error(error);
  return part.data;
}

function mapQqSong(item) {
  const singers = (item.singer || []).map((s) => s.name).filter(Boolean).join(" / ");
  const album = item.album || {};
  const albumMid = album.mid || item.albummid || "";
  const mid = String(item.mid || item.songmid || "");
  const mediaMid = String(item.file?.media_mid || item.media_mid || item.strMediaMid || mid);
  const payPlay = ((item.pay || {}).pay_play) || ((item.pay || {}).payplay) || 0;

  return {
    id: mid || String(item.id || item.songid),
    source: "qq",
    title: item.name || item.songname || "",
    artist: singers,
    album: album.name || item.albumname || "",
    duration_sec: Math.max(0, Math.round(Number(item.interval) || 0)),
    cover_url: albumMid
      ? "https://y.gtimg.cn/music/photo_new/T002R500x500M000" + albumMid + ".jpg"
      : null,
    isrc: null,
    is_vip: Number(payPlay) === 1,
    extra: {
      mid,
      media_mid: mediaMid,
      song_id: String(item.id || item.songid || ""),
    },
  };
}

globalThis.plugin = {
  meta: {
    id: "qq",
    name: "QQ 音乐",
    version: "1.4.0",
    supports_qr_login: false,
    supports_toplists: true,
  },

  checkLogin() {
    const comm = session();
    if (!comm.authst || comm.uin === "0") return false;
    const result = musicu({
      comm, req_0: { module: "music.UserInfo.userInfoServer", method: "GetLoginUserInfo", param: {} },
    });
    const code = Number(result.code || result.req_0?.code);
    if ([1000, 104400, 104401].includes(code)) return false;
    if (code !== 0 || !result.req_0?.data) return null;
    const data = result.req_0.data;
    const id = data.musicid || data.uin || data.base_info?.uin;
    return id ? String(id) === comm.uin : null;
  },

  search(query, limit) {
    const raw = query.trim();
    if (/^https?:\/\//i.test(raw)) {
      const link = qqLink(raw);
      if (link?.kind !== "song") throw new Error("[用户提示]不支持此链接，请检查平台和链接类型");
      const numeric = /^\d+$/.test(link.id);
      const result = musicu({
        comm: session(),
        req_0: {
          module: "music.pf_song_detail_svr", method: "get_song_detail_yqq",
          param: numeric ? { song_id: Number(link.id) } : { song_mid: link.id },
        },
      });
      const song = checkedData(result, "req_0", SONG_ERROR).track_info;
      if (!song?.name || String(numeric ? song.id : song.mid) !== link.id) throw new Error(SONG_ERROR);
      return [mapQqSong(song)];
    }
    // Desktop musicu can report success with is_filter=-2 and an empty list.
    const res = host.http({
      url: "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?" +
        host.qs({ format: "json", w: query, p: 1, n: limit, t: 0 }),
      headers: { Referer: "https://y.qq.com/" },
      anonymous: true,
    });
    if (res.status !== 200) return [];
    const data = JSON.parse(res.body);
    if (Number(data.code)) {
      host.unavailable(data.code);
      return [];
    }
    const list = data.data?.song?.list;
    if (!Array.isArray(list)) throw new Error("Invalid QQ catalog response");
    const tracks = list.filter(s => s?.songmid && s.songname).map(mapQqSong);
    if (list.length && !tracks.length) throw new Error("Invalid QQ song records");
    return tracks;
  },

  getStream(track, quality) {
    const comm = session();
    const { uin, authst } = comm;
    const mid = (track.extra && track.extra.mid) || track.id;
    const mediaMid = (track.extra && track.extra.media_mid) || mid;

    const formats = {
      RS01: { quality: "hires", ext: "flac" },
      F000: { quality: "lossless", ext: "flac" },
      M800: { quality: "high", ext: "mp3" },
      M500: { quality: "standard", ext: "mp3" },
      C400: { quality: "standard", ext: "m4a" },
    };
    for (const [prefix, format] of Object.entries(formats)) {
      if (format.quality !== quality) continue;
      const filename = prefix + mediaMid + "." + format.ext;
      const data = musicu({
        comm,
        req_0: {
          module: "vkey.GetVkeyServer",
          method: "CgiGetVkey",
          param: {
            guid: "8572940120",
            songmid: [mid],
            filename: prefix === "C400" ? undefined : [filename],
            songtype: [0],
            uin,
            loginflag: authst && uin !== "0" ? 1 : 0,
            platform: "20",
          },
        },
      });
      const code = Number(data.code || data.req_0?.code);
      if (code) return host.unavailable(code);
      const vdata = data.req_0?.data;
      const info = vdata?.midurlinfo?.[0];
      if (host.isPreview(vdata) || host.isPreview(info)) return host.previewOnly();
      if (!info?.purl || Number(info.result)) {
        if (Number(info?.result)) host.unavailable(info.result);
        continue;
      }
      const path = info.purl;
      const servers = Array.isArray(vdata.sip) ? vdata.sip.filter(s =>
        /^https?:\/\/(?:[a-z0-9-]+\.)+(?:qq\.com|qqmusic\.com)\/?$/i.test(s)) : [];
      if (!servers.length) servers.push("https://ws.stream.qqmusic.qq.com/");
      const urls = /^(?:https?:)?\/\//i.test(path)
        ? [path.startsWith("//") ? "https:" + path : path]
        : servers.map(s => s.replace(/\/$/, "") + "/" + path.replace(/^\//, ""));
      const [url, ...backup_urls] = new Set(urls.map(u => u.replace(/^http:\/\//i, "https://")));
      const file = path.split("?")[0].split("/").pop();
      const actual = formats[file.slice(0, 4).toUpperCase()] ||
        formats[(info.filename || "").slice(0, 4).toUpperCase()] || format;
      return {
        url, backup_urls,
        headers: { Referer: "https://y.qq.com/" },
        quality: actual.quality,
        ext: actual.ext,
        aes_key_hex: null,
        resolved_from: "qq",
      };
    }
    return null;
  },

  getLyric(track) {
    const mid = (track.extra && track.extra.mid) || track.id;
    const resp = host.http({
      url:
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?" +
        host.qs({
          songmid: mid,
          format: "json",
          nobase64: 0,
          g_tk: 5381,
        }),
      headers: {
        Referer: "https://y.qq.com/",
      },
    });
    try {
      const data = JSON.parse(resp.body || "{}");
      return {
        lrc: data.lyric ? host.base64Decode(data.lyric) : "",
        trans_lrc: data.trans ? host.base64Decode(data.trans) : null,
        roma_lrc: null,
      };
    } catch (_) {
      return { lrc: "", trans_lrc: null, roma_lrc: null };
    }
  },

  getTopLists() {
    const data = musicu({
      comm: { ct: 24, cv: 0 },
      toplist: {
        module: "musicToplist.ToplistInfoServer",
        method: "GetAll",
        param: {},
      },
    });
    const groups = ((((data || {}).toplist || {}).data || {}).group) || [];
    const out = [];
    for (const g of groups) {
      for (const item of g.toplist || []) {
        out.push({
          id: "top:" + String(item.topId),
          source: "qq",
          name: item.title || "",
          cover_url: item.headPicUrl || item.frontPicUrl || null,
          update_frequency: item.updateTips || null,
        });
      }
    }
    return out.slice(0, 20);
  },

  getPlaylistDetail(idOrUrl) {
    const raw = String(idOrUrl || "").trim();
    const link = qqLink(raw);
    const chart = raw.match(/^top:([1-9]\d*)$/)?.[1] || (link?.kind === "toplist" && link.id);
    if (chart) {
      const topId = Number(chart);
      const data = musicu({
        comm: { ct: 24, cv: 0 },
        detail: {
          module: "musicToplist.ToplistInfoServer",
          method: "GetDetail",
          param: { topId, offset: 0, num: 100 },
        },
      });
      const d = checkedData(data, "detail", CHART_ERROR);
      if (!Array.isArray(d.songInfoList)) throw new Error(CHART_ERROR);
      const tracks = d.songInfoList.map(mapQqSong);
      return {
        id: "top:" + chart,
        source: "qq",
        name: ((d.data || {}).title) || "QQ 音乐榜单",
        description: ((d.data || {}).intro) || null,
        cover_url: ((d.data || {}).frontPicUrl) || null,
        creator: "QQ 音乐",
        track_count: tracks.length,
        tracks,
      };
    }

    if (link?.kind === "album") {
      const album = /^\d+$/.test(link.id) ? { albumId: Number(link.id) } : { albumMid: link.id };
      const tracks = [];
      do {
        const result = musicu({
          comm: session(),
          req_0: {
            module: "music.musichallAlbum.AlbumSongList", method: "GetAlbumSongList",
            param: { ...album, begin: tracks.length, num: 100 },
          },
        });
        const data = checkedData(result, "req_0", LIST_ERROR);
        if (!Array.isArray(data.songList) || !data.songList.length) throw new Error(LIST_ERROR);
        for (const item of data.songList) tracks.push(mapQqSong(item.songInfo || item));
        if (!(tracks.length < data.totalNum)) break;
      } while (true);
      return {
        id: link.id, source: "qq", name: tracks[0].album || "QQ 音乐专辑",
        cover_url: tracks[0].cover_url, description: null, creator: tracks[0].artist,
        track_count: tracks.length, tracks,
      };
    }

    const disstid = /^[1-9]\d*$/.test(raw) ? raw : link?.id;
    if (!disstid || link?.kind === "song") throw new Error("[用户提示]不支持此链接，请检查平台和链接类型");

    const resp = host.http({
      url:
        "https://c.y.qq.com/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg?" +
        host.qs({
          type: 1,
          json: 1,
          utf8: 1,
          onlysong: 0,
          new_format: 1,
          disstid,
          format: "json",
        }),
      headers: {
        Referer: "https://y.qq.com/",
      },
    });
    if (resp.status !== 200) throw new Error(LIST_ERROR);
    let data;
    try { data = JSON.parse(resp.body); } catch (_) { throw new Error(LIST_ERROR); }
    const cd = data?.cdlist?.[0];
    if (Number(data?.code) || Number(data?.subcode) || !Array.isArray(cd?.songlist) ||
        (!cd.songlist.length && cd.songnum > 0)) throw new Error(LIST_ERROR);
    const tracks = cd.songlist.map(mapQqSong);
    return {
      id: disstid,
      source: "qq",
      name: cd.dissname || "QQ 音乐歌单",
      description: cd.desc || null,
      cover_url: cd.logo || null,
      creator: cd.nickname || null,
      track_count: tracks.length,
      tracks,
    };
  },

};
