// Bilibili Audio & Video-to-Audio Plugin (Wbi Signing, Hi-Res/DASH .m4s Audio Stream, Favlist & QR Login)

const MIXIN_KEY_ENC_TAB = [
  46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35,
  27, 43, 5, 49, 33, 9, 42, 19, 29, 28, 14, 39, 12, 38, 41, 13,
  37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4,
  22, 25, 54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

const SONG_ERROR = "[用户提示]未能读取单曲，歌曲或视频可能已下架或需要登录";
const LIST_ERROR = "[用户提示]未能读取收藏夹，请检查链接、访问权限或稍后重试";

// The host creates a fresh script context per invocation, with one fixed session.
let cachedHeaders, mixinKey, lastView, lastDash;

function apiHeaders() {
  if (cachedHeaders) return cachedHeaders;
  let cookie = host.cookie() || "";
  const headers = { Referer: "https://www.bilibili.com/" };
  if (!cookie.includes("buvid3=")) {
    const spi = host.http({ url: "https://api.bilibili.com/x/frontend/finger/spi", headers, timeout_ms: 1800 });
    try {
      const b3 = JSON.parse(spi.body || "{}").data?.b_3;
      if (b3) cookie = (cookie ? cookie + "; " : "") + "buvid3=" + b3;
    } catch (_) {}
  }
  if (cookie) headers.Cookie = cookie;
  cachedHeaders = headers;
  return headers;
}

function getWbiMixinKey(headers) {
  const resp = host.http({
    url: "https://api.bilibili.com/x/web-interface/nav",
    headers,
  });
  try {
    const wbiImg = ((JSON.parse(resp.body || "{}").data || {}).wbi_img) || {};
    const imgKey = (wbiImg.img_url || "").split("/").pop().split(".")[0] || "";
    const subKey = (wbiImg.sub_url || "").split("/").pop().split(".")[0] || "";
    const orig = imgKey + subKey;
    if (orig.length < 64) return "";
    return MIXIN_KEY_ENC_TAB.map((i) => orig[i]).join("").slice(0, 32);
  } catch (_) {
    return "";
  }
}

function signWbiParams(params, headers) {
  if (!mixinKey) mixinKey = getWbiMixinKey(headers);
  const curr = Object.assign({}, params, {
    wts: Math.floor(Date.now() / 1000),
  });
  const query = Object.keys(curr)
    .sort()
    .map((k) => {
      const val = String(curr[k]).replace(/[!'()*]/g, "");
      return encodeURIComponent(k) + "=" + encodeURIComponent(val);
    })
    .join("&");
  const wRid = host.md5(query + mixinKey);
  return query + "&w_rid=" + wRid;
}

function apiData(resp, error) {
  let result;
  if (resp.status === 200) {
    try { result = JSON.parse(resp.body); } catch (_) {
      if (error) throw new Error(error);
      throw new Error("B站响应格式错误");
    }
  }
  if (error && (!result?.data || Number(result.code) || result.data.v_voucher)) throw new Error(error);
  if (!result) return null;
  // A verification challenge can arrive with both HTTP 200 and code 0.
  if (result.data?.v_voucher) {
    host.verificationRequired = true;
    return null;
  }
  if (Number(result.code)) return host.unavailable(result.code);
  return result.data;
}

function stripTags(html) {
  return String(html || "")
    .replace(/<[^>]+>/g, "")
    .replace(/&amp;/g, "&")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .trim();
}

function parseDurationStr(dur) {
  const parts = String(dur || "0:0").split(":").map((n) => Number(n) || 0);
  if (parts.length === 3) return parts[0] * 3600 + parts[1] * 60 + parts[2];
  if (parts.length === 2) return parts[0] * 60 + parts[1];
  return parts[0] || 0;
}

function videoInfo(id, headers, error) {
  if (lastView?.id === id) return lastView.view;
  const key = /^av\d+$/i.test(id) ? "aid=" + id.slice(2) : "bvid=" + encodeURIComponent(id);
  const view = apiData(host.http({
    url: "https://api.bilibili.com/x/web-interface/view?" + key, headers,
  }), error);
  if (view) lastView = { id, view };
  return view;
}

function coverUrl(pic) {
  return pic ? pic.replace(/^(?:http:)?\/\//i, "https://") : null;
}

function mapVideo(v, album = "Bilibili", part) {
  return {
    id: v.bvid,
    source: "bilibili",
    title: stripTags(v.title),
    artist: v.author || v.owner?.name || v.upper?.name || "B站UP主",
    album,
    duration_sec: parseDurationStr(part?.duration || v.duration),
    cover_url: coverUrl(v.pic || v.cover),
    isrc: null,
    is_vip: false,
    extra: { bvid: v.bvid, cid: String(part?.cid || v.cid || "") },
  };
}

globalThis.plugin = {
  meta: {
    id: "bilibili",
    name: "B站音频",
    version: "1.3.0",
    supports_qr_login: true,
    supports_toplists: false,
  },

  checkLogin() {
    const resp = host.http({
      url: "https://api.bilibili.com/x/web-interface/nav",
      headers: { Referer: "https://www.bilibili.com/" }, follow_redirects: false, timeout_ms: 4500,
    });
    if (resp.status !== 200) return null;
    const result = JSON.parse(resp.body);
    if (result.code === -101) return false;
    return result.code === 0 && typeof result.data?.isLogin === "boolean" ? result.data.isLogin : null;
  },

  search(query, limit) {
    const raw = query.trim();
    if (/^https?:\/\//i.test(raw)) {
      const match = raw.match(/^https?:\/\/(?:(?:www|m)\.)?bilibili\.com\/video\/(BV[a-z0-9]{10}|av[1-9]\d*)\/?(?:\?([^#\s]*))?(?:#[^\s]*)?$/i);
      if (!match) throw new Error("[用户提示]不支持此链接，请检查平台和链接类型");
      const view = videoInfo(match[1], apiHeaders(), SONG_ERROR);
      const page = Number(match[2]?.match(/(?:^|&)p=([1-9]\d*)(?:&|$)/)?.[1] || 1);
      const part = view.pages?.[page - 1];
      const cid = part?.cid || (page === 1 && view.cid);
      if (!view.bvid || !view.title || !cid ||
          (/^av/i.test(match[1]) ? String(view.aid) !== match[1].slice(2) : view.bvid !== match[1])) {
        throw new Error(SONG_ERROR);
      }
      return [mapVideo(view, "Bilibili", part)];
    }
    const headers = apiHeaders();
    const signed = signWbiParams({
      search_type: "video",
      keyword: query,
      page: 1,
      page_size: Math.min(Number(limit) || 20, 30),
    }, headers);
    const resp = host.http({
      url: "https://api.bilibili.com/x/web-interface/wbi/search/type?" + signed,
      headers,
    });
    const list = apiData(resp)?.result || [];

    return list.filter(v => v.bvid).map(v => mapVideo(v));
  },

  getStream(track, quality) {
    const lossless = quality === "lossless" || quality === "hires";
    const headers = apiHeaders();
    const bvid = (track.extra && track.extra.bvid) || track.id;
    let cid = track.extra && track.extra.cid;
    if (!cid) {
      const view = videoInfo(bvid, headers);
      cid = String(view?.cid || view?.pages?.[0]?.cid || "");
    }
    if (!cid) return null;

    try {
      if (lastDash?.bvid !== bvid || lastDash.cid !== cid || (lossless && !lastDash.lossless)) {
        const signed = signWbiParams({
          bvid, cid, fnval: lossless ? 4048 : 16, fnver: 0, fourk: 1,
        }, headers);
        const data = apiData(host.http({
          url: "https://api.bilibili.com/x/player/wbi/playurl?" + signed, headers,
        }));
        if (host.isPreview(data)) return host.previewOnly();
        if (!data?.dash) return null;
        lastDash = { bvid, cid, lossless, dash: data.dash };
      }
      const dash = lastDash.dash;
      const flac = lossless && dash.flac?.audio;
      const playable = (a) => a && (a.baseUrl || a.base_url) && !host.isPreview(a);
      const isHigh = (a) => Number(a.id) === 30280 || a.bandwidth > 160000;
      let best = playable(flac) ? flac : null;
      if (!best) {
        for (const audio of dash.audio || []) {
          if (!playable(audio) || (quality === "standard" && isHigh(audio))) continue;
          if (!best || Number(audio.bandwidth) > Number(best.bandwidth)) best = audio;
        }
      }
      if (!best) return null;
      const audioUrl = best.baseUrl || best.base_url;
      const backups = best.backupUrl || best.backup_url;
      return {
        url: audioUrl,
        backup_urls: Array.isArray(backups) ? backups.filter(url =>
          /^https:\/\/(?:[a-z0-9-]+\.)+(?:bilivideo\.(?:com|cn)|biliapi\.net|akamaized\.net)\/[^\s\\]+$/i.test(url)) : [],
        headers: {
          Referer: "https://www.bilibili.com/",
          Origin: "https://www.bilibili.com",
        },
        quality: best === flac ? "lossless" : isHigh(best) ? "high" : "standard",
        ext: best === flac ? "flac" : "m4a",
        aes_key_hex: null,
        resolved_from: "bilibili",
      };
    } catch (_) {
      return null;
    }
  },

  getLyric() {
    return { lrc: "", trans_lrc: null, roma_lrc: null };
  },

  getPlaylistDetail(idOrUrl) {
    const raw = String(idOrUrl || "").trim();
    const mediaId = raw.match(/^(?:ml)?([1-9]\d*)$/)?.[1] ||
      raw.match(/^https?:\/\/space\.bilibili\.com\/\d+\/favlist\/?\?(?:[^#\s]*&)?fid=([1-9]\d*)(?:[&#][^\s]*)?$/i)?.[1] ||
      raw.match(/^https?:\/\/(?:www\.)?bilibili\.com\/(?:medialist\/(?:play|detail)|list)\/ml([1-9]\d*)\/?(?:[?#][^\s]*)?$/i)?.[1];
    if (!mediaId) throw new Error("[用户提示]不支持此链接，请检查平台和链接类型");
    const tracks = [];
    let info, previousFirst, seen = 0;
    for (let pn = 1; ; pn++) {
      const data = apiData(host.http({
        url: "https://api.bilibili.com/x/v3/fav/resource/list?" +
          host.qs({ media_id: mediaId, pn, ps: 20, platform: "web" }),
        headers: { Referer: "https://www.bilibili.com/" },
      }), LIST_ERROR);
      if (pn === 1) info = data.info;
      if (!info || !Array.isArray(data.medias)) throw new Error(LIST_ERROR);
      const first = data.medias[0]?.bvid || data.medias[0]?.id;
      if (first && first === previousFirst) throw new Error(LIST_ERROR);
      previousFirst = first;
      for (const media of data.medias) {
        if (media?.bvid) tracks.push(mapVideo(media, info.title || "B站收藏夹"));
      }
      seen += data.medias.length;
      if (!data.medias.length && (pn > 1 || info.media_count > 0 || data.has_more)) throw new Error(LIST_ERROR);
      if (data.has_more === false || data.has_more === 0 || seen >= info.media_count ||
          (!data.has_more && !info.media_count)) break;
    }
    return {
      id: mediaId,
      source: "bilibili",
      name: info.title || "B站收藏夹",
      description: info.intro || null,
      cover_url: coverUrl(info.cover),
      creator: ((info.upper || {}).name) || null,
      track_count: tracks.length,
      tracks,
    };
  },

  qrLoginCreate() {
    const resp = host.http({
      url: "https://passport.bilibili.com/x/passport-login/web/qrcode/generate",
      headers: { Referer: "https://www.bilibili.com/" },
    });
    const data = (JSON.parse(resp.body || "{}").data) || {};
    if (!data.qrcode_key || !data.url) {
      throw new Error("获取 B站扫码二维码失败");
    }
    return {
      source: "bilibili",
      key: data.qrcode_key,
      qr_url: data.url,
      qr_image_base64: null,
    };
  },

  qrLoginPoll(key) {
    const resp = host.http({
      url:
        "https://passport.bilibili.com/x/passport-login/web/qrcode/poll?qrcode_key=" +
        encodeURIComponent(key),
      headers: { Referer: "https://www.bilibili.com/" },
    });
    const data = (JSON.parse(resp.body || "{}").data) || {};
    if (data.code === 86101) return { status: "waiting" };
    if (data.code === 86090) return { status: "scanned" };
    if (data.code === 0) {
      return {
        status: "authorized",
        cookie: resp.set_cookie || "",
        nickname: "B站用户",
      };
    }
    return {
      status: "expired",
      message: data.message || "二维码已过期",
    };
  },
};
