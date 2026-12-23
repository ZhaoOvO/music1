// Public search metadata only. Each site is installed as a separate, opt-in source.
const music = /<a href="\/music\/(\d+)" class="hover-zoom[^>]*>[^]*?<span class="text-primary[^>]*>([^<]+)<\/span>[^]*?<small class="text-jade[^>]*>([^<]+)<\/small>/g;
const table = /<a href="\/(?:song|play)\/(\d+)" class="text-info[^>]*>([^<]+)<\/a>\s*<\/td>\s*<td[^>]*>([^<]+)<\/td>/g;
const cards = /<a href="\/[a-z]+\/(\d+)\.html">\s*<div class="pic">[^]*?<h3>([^<]+)<\/h3>[^]*?<div class="(?:singer|s)">([^<]+)<\/div>/g;
const rows = /<a href="\/song\/(\d+)" class="srcsong-item">\s*<div>\s*<span class="srcsong-name">(.*?)<\/span>\s*-\s*<span class="srcsinger-name">(.*?)<\/span>\s*<\/div>/gs;
const sites = {
  fangpi: ["放屁音乐", "www.fangpiw.com/s/", music],
  gequbao: ["歌曲宝", "www.gequbao.com/s/", music],
  gequke: ["歌曲客", "www.gequke.com/search?s=", table],
  gequhai: ["歌曲海", "www.gequhai.com/search?s=", table],
  fivesong: ["5Song", "www.5song.xyz/search.html?keyword=", cards],
  heishan: ["黑山音乐", "www.163cn.cc/search.html?keyword=", cards],
  sgogo: ["搜歌网", "www.sgogo.com/src/", rows],
  xmfwav: ["小蜜蜂音乐", "www.xmfwav.com/src/", rows],
  kkws: ["开开无损", "www.kkws.cc/search.html?key=", /<a href="\/detail\/([\da-f]{32})" title="([^"]+)免费下载">[^]*?<em>\s*演唱：([^<]+)<\/em>/g],
  yinyuedao: ["音乐岛", "1mp3.top/search.html?keyword=", /<a href="\/mdetail\/([\w=-]{1,100})"[^>]*class="song-row">\s*<div class="row">\s*<div[^>]*>([^<]+)<\/div>\s*<div[^>]*>([^<]+)<\/div>/g],
  leedodo: ["乐多多", "music.leedodo.com/?s=", /<a href="https:\/\/music\.leedodo\.com\/song\/(\d+)\/"[^>]*>([^<]+)<\/a><\/div>\s*<div class="[^"]*post_artist[^"]*">\s*<a [^>]*>([^<]+)<\/a>/g],
  myfreemp3: ["MyFreeMP3", "www.myfreemp3.com.cn/api.php?action=songs&page=1&q="],
  buguyy: ["布谷音乐", "buguyy.top/api/search?keyword="],
  xiageba: ["下歌吧", "so.liumingye.cn/api/music/search?page=1&pageSize=20&q="],
  yinyueku: ["音乐库", "yinyueku.cn/api.php?types=search&search_meta=1&count=20&pages=1&name="],
  htqyy: ["好听轻音乐网", "www.htqyy.com/home/search?wd=", /<span class="title"><a href="\/play\/(\d+)"[^>]+title="([^"]+)"[^>]*>[^<]*<\/a><\/span>\s*<span class="artistName"><a [^>]+>([^<]+)<\/a>/g],
};
const source = host.source;
const [name, path, pattern] = sites[source];
function text(s) {
  return String(s || "").replace(/<[^>]*>/g, "").replace(/&nbsp;/g, " ").replace(/&#0*39;/g, "'")
    .replace(/&quot;/g, '"').replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&").trim();
}
globalThis.plugin = {
  meta: { id: source, name, version: "1.0.0" },
  search(query, limit = 20) {
    const term = query.trim();
    if (!term || term === "." || term === ".." || /^https?:/i.test(term) || limit <= 0) return [];
    const scheme = source === "htqyy" ? "http://" : "https://";
    const res = host.http({ url: scheme + path + encodeURIComponent(term), anonymous: true, follow_redirects: false, timeout_ms: 5000 });
    if (res.status !== 200) return [];
    const tracks = [];
    function add(id, title, artist, album) {
      title = text(title);
      if (title && id) tracks.push({ id, source, title, artist: text(artist), album: text(album), duration_sec: 0, cover_url: null, isrc: null, extra: {} });
    }
    if (source === "buguyy" || source === "xiageba") {
      const data = JSON.parse(res.body);
      if ((source === "buguyy" && !data?.success) || !Array.isArray(data?.data)) throw new Error(`Invalid ${name} response`);
      for (const t of data.data) {
        if (typeof t?.id === "string" && /^[\w+-]{1,64}={0,2}$/.test(t.id)) add(t.id, t.title, t.singer || t.artist, t.album);
        if (tracks.length >= limit) break;
      }
    } else if (source === "myfreemp3" || source === "yinyueku") {
      const data = JSON.parse(res.body);
      for (const t of Array.isArray(data) ? data : data.items) {
        if (/^[1-9]\d{0,15}$/.test(t?.id)) add(String(t.id), t.name, Array.isArray(t.artist) ? t.artist.join(" / ") : t.artist, t.album);
        if (tracks.length >= limit) break;
      }
    } else {
      if (/<title>\s*(?:安全验证|跳转提示|Just a moment)/i.test(res.body)) host.verificationRequired = true;
      for (const [, id, title, artist] of res.body.matchAll(pattern)) {
        add(id, title, artist);
        if (tracks.length >= limit) break;
      }
    }
    return tracks;
  },
};
