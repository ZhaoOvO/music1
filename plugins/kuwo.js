// Kuwo Music: catalog, authorized streams and timed LRC.

function cleanHtml(s) {
  return String(s || "")
    .replace(/&nbsp;/g, " ")
    .replace(/&amp;/g, "&")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&apos;/g, "'")
    .trim();
}

function fmtLrcTime(secStr) {
  const sec = parseFloat(secStr) || 0;
  const m = Math.floor(sec / 60);
  const s = (sec - m * 60).toFixed(2);
  const mm = m < 10 ? "0" + m : String(m);
  const ss = parseFloat(s) < 10 ? "0" + s : String(s);
  return "[" + mm + ":" + ss + "]";
}

globalThis.plugin = {
  meta: {
    id: "kuwo",
    name: "酷我音乐",
    version: "1.2.0",
    supports_qr_login: false,
    supports_toplists: false,
  },

  search(query, limit) {
    const url =
      "https://search.kuwo.cn/r.s?" +
      host.qs({
        client: "kt",
        all: query,
        pn: 0,
        rn: Number(limit) || 25,
        ver: "kwplayer_ar_9.2.2.1",
        vipver: "1",
        show_copyright_off: 1,
        newver: 1,
        ft: "music",
        cluster: 0,
        strategy: 2012,
        encoding: "utf8",
        rformat: "json",
        vermerge: 1,
        mobi: 1,
      });
    const resp = host.http({
      url,
      headers: { Referer: "https://www.kuwo.cn/" },
    });
    if (resp.status !== 200 || !resp.body) return [];
    try {
      // Older responses use single-quoted strings; don't corrupt apostrophes in real JSON.
      const body = /^\s*\{\s*'/.test(resp.body)
        ? resp.body.replace(/'((?:\\.|[^'\\])*)'/g, (_, s) => '"' + s.replace(/\\'/g, "'").replace(/"/g, '\\"') + '"')
        : resp.body;
      const data = JSON.parse(body);
      if (data.code != null && ![0, 200].includes(Number(data.code))) {
        host.unavailable(data.code);
        return [];
      }
      return (data.abslist || []).filter((item) => item && (item.MUSICRID || item.RID)).map((item) => {
        const rid = String(item.MUSICRID || item.RID).replace(/^MUSIC_/, "");
        const pic = item.web_albumpic_short
          ? "https://img2.kuwo.cn/star/albumcover/" + item.web_albumpic_short.replace("120/", "500/")
          : null;
        return {
          id: rid,
          source: "kuwo",
          title: cleanHtml(item.SONGNAME || item.NAME),
          artist: cleanHtml(item.ARTIST).replace(/&/g, " / "),
          album: cleanHtml(item.ALBUM),
          duration_sec: Math.max(0, Math.round(Number(item.DURATION) || 0)),
          cover_url: pic,
          isrc: null,
          is_vip: Number(item.payInfo?.play) === 1,
          extra: { rid },
        };
      });
    } catch (_) {
      throw new Error("Invalid Kuwo catalog response");
    }
  },

  getStream(track, quality) {
    const rid = (track.extra && track.extra.rid) || track.id;
    const br = { lossless: "2000kflac", high: "320kmp3", standard: "128kmp3" }[quality];
    if (!br) return null;
    const resp = host.http({
      url:
        "https://mobi.kuwo.cn/mobi.s?" +
        host.qs({
          f: "web",
          user: 0,
          type: "convert_url_with_sign",
          br,
          source: "kwplayer_ar_5.1.0.0_B_jiakong_vh.apk",
          rid,
        }),
      headers: { "User-Agent": "okhttp/3.10.0" },
    });
    const headers = { Referer: "https://www.kuwo.cn/" };
    if (resp.status >= 400 && resp.status < 500) return null;
    try {
      const result = JSON.parse(resp.body || "{}");
      const d = result.data || result;
      if (result.code != null && ![0, 200].includes(Number(result.code))) return host.unavailable(result.code);
      if (host.isPreview(result) || host.isPreview(d)) return host.previewOnly();
      if (resp.status === 200 && d.url) {
        const rate = String(d.bitrate || d.br || "");
        const kbps = host.kbps(rate);
        const ext = (d.format || d.url.match(/\.(mp3|flac|aac|m4a)(?:\?|$)/i)?.[1] ||
          (/flac/i.test(rate || br) ? "flac" : "mp3")).toLowerCase();
        const high = kbps ? kbps > 128 : quality === "high";
        return {
          url: d.url,
          headers,
          quality: ext === "flac" ? "lossless" : high ? "high" : "standard",
          ext,
          aes_key_hex: null,
          resolved_from: "kuwo",
        };
      }
    } catch (_) {}

    if (quality !== "standard") return null;
    const antiResp = host.http({
      url:
        "https://antiserver.kuwo.cn/anti.s?type=convert_url&format=mp3&response=url&rid=MUSIC_" +
        encodeURIComponent(rid),
      headers,
    });
    const text = (antiResp.body || "").trim();
    if (antiResp.status !== 200 || !/^https?:\/\/\S+$/i.test(text)) return null;
    return {
      url: text,
      headers,
      quality: "standard",
      ext: "mp3",
      aes_key_hex: null,
      resolved_from: "kuwo",
    };
  },

  getLyric(track) {
    const rid = (track.extra && track.extra.rid) || track.id;
    const resp = host.http({
      url:
        "https://m.kuwo.cn/newh5/singles/songinfoandlrc?musicId=" +
        encodeURIComponent(rid),
      headers: { Referer: "https://www.kuwo.cn/" },
    });
    try {
      const list = (((JSON.parse(resp.body || "{}").data) || {}).lrclist) || [];
      const lines = list.map((i) => fmtLrcTime(i.time) + (i.lineLyric || ""));
      return {
        lrc: lines.join("\n"),
        trans_lrc: null,
        roma_lrc: null,
      };
    } catch (_) {
      return { lrc: "", trans_lrc: null, roma_lrc: null };
    }
  },
};
