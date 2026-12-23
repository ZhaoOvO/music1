// 千千音乐 publishes its catalog as Nuxt page data. Decode literals, never execute page scripts.
const songId = /^T[0-9]{1,20}$/;
const lyricUrl = /^https:\/\/static-qianqian\.taihe\.com\/[\w/-]+\.(?:lrc|txt)$/i;

function catalog(html) {
  const page = html.match(/window\.__NUXT__=\(function\(([\w$,]*)\)\{return ([^<]+)\}\(([^<]*)\)\);<\/script>/);
  if (!page) throw new Error("Invalid Qianqian search page");

  // Nuxt interns repeated values as function arguments, and omits the zero in -.1.
  const refs = Object.create(null);
  function json(text) {
    return JSON.parse(text.replace(/"(?:[^"\\]|\\.)*"|-?\d*\.\d+|[\w$]+:?/g, token => {
      if (token.endsWith(":")) return '"' + token.slice(0, -1) + '":';
      if (token.startsWith("-.")) return "-0" + token.slice(1);
      if (token.startsWith(".")) return "0" + token;
      return refs[token] ?? token;
    }));
  }
  const values = json("[" + page[3] + "]");
  page[1].split(",").forEach((name, i) => { refs[name] = JSON.stringify(values[i]); });
  const result = json(page[2]).data[0].songsData;
  if (!Array.isArray(result?.typeTrack)) throw new Error("Invalid Qianqian catalog");
  return result;
}

globalThis.plugin = {
  meta: { id: "qianqian", name: "千千音乐", version: "1.0.0" },

  search(query, limit = 20) {
    const tracks = [];
    for (let pageNo = 1; pageNo <= 3 && tracks.length < limit; pageNo++) {
      const response = host.http({
        url: "https://music.91q.com/search?" + host.qs({ word: query, pageNo }),
        anonymous: true,
      });
      if (response.status !== 200) break;
      const { typeTrack, haveMore } = catalog(response.body);
      const before = tracks.length;
      for (const song of typeTrack) {
        if (!songId.test(song?.TSID) || !song.title) continue;
        const extra = {};
        if (lyricUrl.test(song.lyric)) extra.lyric = song.lyric;
        if (song.trail_audio_info?.path) extra.preview = "1";
        tracks.push({
          id: song.TSID,
          source: "qianqian",
          title: song.title,
          artist: song.artist.map(a => a.name).filter(Boolean).join(" / "),
          album: song.albumTitle || "",
          duration_sec: Math.max(0, Math.round(Number(song.duration) || 0)),
          cover_url: /^https:\/\/img\d+\.dmhmusic\.com\/[\w/-]+\.(?:jpe?g|png|webp)$/i.test(song.pic) ? song.pic : null,
          isrc: song.isrc || null,
          is_vip: Number(song.isVip) === 1,
          extra,
        });
        if (tracks.length >= limit) break;
      }
      if (!Number(haveMore) || tracks.length === before) break;
    }
    return tracks;
  },

  getStream(track) {
    // The public page only offers previews. Full playback requires the official signed player.
    return track.extra?.preview === "1" ? host.previewOnly() : null;
  },

  getLyric(track) {
    const url = track.extra?.lyric;
    if (!songId.test(track.id) || !lyricUrl.test(url)) return { lrc: "" };
    const response = host.http({ url, anonymous: true, follow_redirects: false });
    return { lrc: response.status === 200 ? response.body.trim() : "" };
  },
};
