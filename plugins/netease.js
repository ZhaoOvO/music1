// NetEase Cloud Music Plugin (EAPI Crypto, Lossless/Hi-Res VIP Stream, Verbatim Lyrics & QR Login)

const EAPI_KEY = "e82ckenh8dichen8";
const SONG_ERROR = "[用户提示]未能读取单曲，歌曲或视频可能已下架或需要登录";
const LIST_ERROR = "[用户提示]未能读取歌单或专辑，请检查链接、访问权限或稍后重试";

function neteaseLink(raw) {
  const match = raw.match(/^https?:\/\/(?:y\.)?music\.163\.com\/(?:#\/)?(?:m\/)?(song|playlist|album|discover\/toplist)(?:\/([1-9]\d*))?\/?(?:\?([^#\s]*))?(?:#[^\s]*)?$/i);
  if (!match) return;
  const id = match[2] || match[3]?.match(/(?:^|&)id=([1-9]\d*)(?:&|$)/)?.[1];
  if (id) return { kind: match[1].toLowerCase(), id };
}

function songDetails(ids, error) {
  const data = eapiRequest("/api/v3/song/detail", "v3/song/detail", {
    c: JSON.stringify(ids.map(id => ({ id }))),
  });
  if ((data?.code != null && Number(data.code) !== 200) || !Array.isArray(data?.songs) || !data.songs.length) {
    throw new Error(error);
  }
  return data.songs;
}

function eapiRequest(apiPath, urlPath, payloadObj) {
  const cookie = host.cookie() || "";
  const headerObj = {
    osver: "Microsoft-Windows-10-Professional-build-22631-64bit",
    deviceId: "",
    os: "pc",
    appver: "3.0.18.203152",
    versioncode: "140",
    mobilename: "",
    buildver: String(Math.floor(Date.now() / 1000)),
    resolution: "1920x1080",
    __csrf: "",
    channel: "",
    requestId: Date.now() + "_" + String(Math.floor(Math.random() * 1000)).padStart(4, "0"),
  };
  const musicU = (cookie.match(/MUSIC_U=([^;\s]+)/) || [])[1];
  if (musicU) {
    headerObj.MUSIC_U = musicU;
  }

  const bodyData = Object.assign({}, payloadObj, {
    header: JSON.stringify(headerObj),
  });
  const text = JSON.stringify(bodyData);
  const msg = "nobody" + apiPath + "use" + text + "md5forencrypt";
  const digest = host.md5(msg);
  const plain = apiPath + "-36cd479b6b5-" + text + "-36cd479b6b5-" + digest;
  const paramsHex = host.aes128EcbHex(EAPI_KEY, plain);

  const fullCookie =
    "os=pc; appver=3.0.18.203152; " + (cookie ? cookie : "");

  const resp = host.http({
    url: "https://interface3.music.163.com/eapi/" + urlPath,
    method: "POST",
    headers: {
      "Content-Type": "application/x-www-form-urlencoded",
      Referer: "https://music.163.com/",
      Origin: "https://music.163.com",
      Cookie: fullCookie,
    },
    body: "params=" + encodeURIComponent(paramsHex),
  });

  if (resp.status !== 200 || !resp.body) return {};
  try {
    return JSON.parse(resp.body);
  } catch (_) {
    return {};
  }
}

function mapSong(s) {
  const artists = (s.ar || s.artists || []).map((a) => a.name).filter(Boolean).join(" / ");
  const al = s.al || s.album || {};
  return {
    id: String(s.id),
    source: "netease",
    title: s.name || "",
    artist: artists,
    album: al.name || "",
    duration_sec: Math.round((s.dt || s.duration || 0) / 1000),
    cover_url: al.picUrl ? al.picUrl + "?param=500y500" : null,
    isrc: null,
    is_vip: s.fee === 1,
    extra: {},
  };
}

// YRC uses absolute milliseconds. Preserve both rests and word lengths in inline LRC.
function wordLrc(yrc) {
  const lines = [];
  let synced = false;
  for (const row of yrc.split(/\r?\n/)) {
    const line = /^\[(\d+),(\d+)\](.*)$/.exec(row);
    if (!line) continue;
    const start = Number(line[1]), end = start + Number(line[2]);
    if (!Number.isSafeInteger(end) || start >= 60000000) continue;
    const parts = line[3].split(/\((\d+),(\d+),\d+\)/);
    let previous = start, timed = false, valid = !parts[0];
    let plain = parts[0], text = "";
    for (let i = 1; i < parts.length; i += 3) {
      const ms = Number(parts[i]), duration = Number(parts[i + 1]), word = parts[i + 2];
      if (ms < previous || ms + duration > end) valid = false;
      previous = ms;
      if (duration > 0 && word.trim()) timed = true;
      plain += word;
      text += `<${ms - start},${duration},0>${word}`;
    }
    if (!plain.trim()) continue;
    // A bad row must not discard the timings of the rest of the song.
    if (valid && timed) synced = true;
    const minutes = String(Math.floor(start / 60000)).padStart(2, "0");
    const seconds = (start % 60000 / 1000).toFixed(3).padStart(6, "0");
    lines.push(`[${minutes}:${seconds}]${valid && timed ? text : plain}`);
  }
  return synced ? lines.join("\n") : "";
}

globalThis.plugin = {
  meta: {
    id: "netease",
    name: "网易云音乐",
    version: "1.4.0",
    supports_qr_login: true,
    supports_toplists: true,
  },

  checkLogin() {
    const resp = host.http({
      url: "https://music.163.com/api/nuser/account/get",
      headers: { Referer: "https://music.163.com/" }, follow_redirects: false, timeout_ms: 4500,
    });
    if (resp.status !== 200) return null;
    const data = JSON.parse(resp.body);
    if (data.code === 301 || (data.code === 200 && data.account === null)) return false;
    return data.code === 200 && data.account?.id > 0 ? true : null;
  },

  search(query, limit) {
    const raw = query.trim();
    if (/^https?:\/\//i.test(raw)) {
      const link = neteaseLink(raw);
      if (link?.kind !== "song") throw new Error("[用户提示]不支持此链接，请检查平台和链接类型");
      const song = songDetails([Number(link.id)], SONG_ERROR).find(s => String(s?.id) === link.id);
      if (!song?.name) throw new Error(SONG_ERROR);
      return [mapSong(song)];
    }
    const data = eapiRequest("/api/cloudsearch/pc", "cloudsearch/pc", {
      s: query,
      type: 1,
      limit: Number(limit) || 25,
      offset: 0,
      total: true,
    });
    if (data.code != null && Number(data.code) !== 200) {
      host.unavailable(data.code);
      return [];
    }
    if (!data.result && host.httpStatus === 200) throw new Error("Invalid NetEase catalog response");
    const songs = data.result?.songs || [];
    return songs.filter((s) => s && s.id).map(mapSong);
  },

  getStream(track, quality) {
    const levelMap = {
      hires: "hires",
      lossless: "lossless",
      high: "exhigh",
      standard: "standard",
    };
    const level = levelMap[quality] || "standard";
    const data = eapiRequest(
      "/api/song/enhance/player/url/v1",
      "song/enhance/player/url/v1",
      {
        ids: "[" + String(track.id) + "]",
        level,
        encodeType: level === "hires" || level === "lossless" ? "flac" : "mp3",
      }
    );
    if (data.code != null && Number(data.code) !== 200) return host.unavailable(data.code);
    const item = data.data?.[0];
    if (item?.code != null && Number(item.code) !== 200) return host.unavailable(item.code);
    if (host.isPreview(item)) return host.previewOnly();
    if (!item?.url) return null;
    const actual = item.level;
    const hires = actual === "hires" || actual === "jymaster";
    const ext = (item.type || item.encodeType || (hires || actual === "lossless" ? "flac" : "mp3")).toLowerCase();
    if (ext === "av3a") return null;

    const resolvedQuality = ext === "flac"
      ? (hires ? "hires" : "lossless")
      : (actual === "higher" || actual === "exhigh" || (!actual && host.kbps(item.br) > 128) ? "high" : "standard");

    return {
      url: item.url.replace(/^http:\/\//i, "https://"),
      headers: {
        Referer: "https://music.163.com/",
      },
      quality: resolvedQuality,
      ext,
      aes_key_hex: null,
      resolved_from: "netease",
    };
  },

  getLyric(track) {
    const query = "?id=" + encodeURIComponent(track.id) + "&lv=-1&kv=-1&tv=-1&rv=-1";
    for (const path of ["/v1" + query + "&yv=-1&ytv=-1&yrv=-1", query]) {
      const resp = host.http({
        url: "https://music.163.com/api/song/lyric" + path,
        headers: { Referer: "https://music.163.com/" },
        anonymous: true, timeout_ms: 2200,
      });
      if (resp.status === 401 || resp.status === 403 || resp.status === 429) break;
      if (resp.status !== 200) continue;
      let data;
      try { data = JSON.parse(resp.body); } catch (_) { continue; }
      if (data?.code != null && Number(data.code) !== 200) {
        if ([401, 403, 429].includes(Number(data.code))) break;
        continue;
      }
      const lyric = field => typeof field?.lyric === "string" ? field.lyric.trim() : "";
      const timed = wordLrc(lyric(data?.yrc));
      const lrc = timed || lyric(data?.lrc);
      const aligned = (words, lines) => (timed ? lyric(words) || lyric(lines) : lyric(lines) || lyric(words)) || null;
      if (lrc) return {
        lrc,
        trans_lrc: aligned(data.ytlrc, data.tlyric),
        roma_lrc: aligned(data.yromalrc, data.romalrc),
      };
      if (data?.nolyric || data?.uncollected) break;
    }
    return { lrc: "", trans_lrc: null, roma_lrc: null };
  },

  getTopLists() {
    const resp = host.http({
      url: "https://music.163.com/api/toplist",
      headers: { Referer: "https://music.163.com/" },
    });
    try {
      const list = (JSON.parse(resp.body || "{}").list || []).slice(0, 16);
      return list.map((item) => ({
        id: String(item.id),
        source: "netease",
        name: item.name || "",
        cover_url: item.coverImgUrl || null,
        update_frequency: item.updateFrequency || null,
      }));
    } catch (_) {
      return [];
    }
  },

  getPlaylistDetail(idOrUrl) {
    const raw = String(idOrUrl || "").trim();
    const link = neteaseLink(raw);
    const pid = /^[1-9]\d*$/.test(raw) ? raw : link?.id;
    if (!pid || link?.kind === "song") throw new Error("[用户提示]不支持此链接，请检查平台和链接类型");

    if (link?.kind === "album") {
      const path = "v1/album/" + pid;
      const data = eapiRequest("/api/" + path, path, {});
      const album = data?.album;
      if ((data?.code != null && Number(data.code) !== 200) || !album || !Array.isArray(data.songs)) {
        throw new Error(LIST_ERROR);
      }
      const tracks = data.songs.map(mapSong);
      return {
        id: pid, source: "netease", name: album.name || "网易云专辑",
        description: album.description || null, cover_url: album.picUrl || null,
        creator: album.artist?.name || null, track_count: tracks.length, tracks,
      };
    }

    const data = eapiRequest("/api/v6/playlist/detail", "v6/playlist/detail", {
      id: pid,
      n: 1000,
      s: 0,
    });
    const pl = data?.playlist;
    if ((data?.code != null && Number(data.code) !== 200) || !pl ||
        (!Array.isArray(pl.tracks) && !Array.isArray(pl.trackIds))) throw new Error(LIST_ERROR);
    let songs = pl.tracks || [];
    if (pl.trackIds?.length > songs.length) {
      songs = [];
      for (let i = 0; i < pl.trackIds.length; i += 300) {
        songs.push(...songDetails(pl.trackIds.slice(i, i + 300).map(t => t.id), LIST_ERROR));
      }
    }
    if (!songs.length && pl.trackCount > 0) throw new Error(LIST_ERROR);
    const tracks = songs.map(mapSong);

    return {
      id: pid,
      source: "netease",
      name: pl.name || "网易云歌单",
      description: pl.description || null,
      cover_url: pl.coverImgUrl || null,
      creator: (pl.creator || {}).nickname || null,
      track_count: tracks.length,
      tracks,
    };
  },

  qrLoginCreate() {
    const data = eapiRequest("/api/login/qrcode/unikey", "login/qrcode/unikey", {
      type: 1,
    });
    const unikey = data.unikey;
    if (!unikey) throw new Error("获取网易云登录二维码失败");
    return {
      source: "netease",
      key: unikey,
      qr_url: "https://music.163.com/login?codekey=" + encodeURIComponent(unikey),
      qr_image_base64: null,
    };
  },

  qrLoginPoll(key) {
    const cookieHeader = "os=pc; appver=3.0.18.203152";
    // Use EAPI raw response with Set-Cookie capture via direct HTTP
    const apiPath = "/api/login/qrcode/client/login";
    const payload = JSON.stringify({
      key,
      type: 1,
      header: JSON.stringify({ os: "pc", appver: "3.0.18.203152" }),
    });
    const digest = host.md5("nobody" + apiPath + "use" + payload + "md5forencrypt");
    const plain = apiPath + "-36cd479b6b5-" + payload + "-36cd479b6b5-" + digest;
    const paramsHex = host.aes128EcbHex(EAPI_KEY, plain);
    const pollResp = host.http({
      url: "https://interface3.music.163.com/eapi/login/qrcode/client/login",
      method: "POST",
      headers: {
        "Content-Type": "application/x-www-form-urlencoded",
        Referer: "https://music.163.com/",
        Cookie: cookieHeader,
      },
      body: "params=" + encodeURIComponent(paramsHex),
    });

    let body = {};
    try {
      body = JSON.parse(pollResp.body || "{}");
    } catch (_) {}

    if (body.code === 801) return { status: "waiting" };
    if (body.code === 802) return { status: "scanned" };
    if (body.code === 803) {
      const cookie = body.cookie || pollResp.set_cookie || "";
      return {
        status: "authorized",
        cookie,
        nickname: body.nickname || "网易云用户",
      };
    }
    return {
      status: "expired",
      message: body.message || "二维码已过期，请刷新重试",
    };
  },
};
