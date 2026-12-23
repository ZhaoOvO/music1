import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

function load(name, credential, respond) {
  const host = {
    cookie: () => credential,
    qs: fields => Object.entries(fields).map(([k, v]) => `${k}=${encodeURIComponent(v)}`).join("&"),
    md5: text => createHash("md5").update(text).digest("hex"),
    http(opts) {
      assert.equal(opts.anonymous, true);
      const result = respond(new URL(opts.url), opts);
      return { status: 200, body: typeof result === "string" ? result : JSON.stringify(result) };
    },
    unavailable(code) { this.providerCode = code; return null; },
    isPreview: item => !!item.is_preview,
    previewOnly() { this.preview = true; return null; },
  };
  const context = { host };
  vm.runInNewContext(readFileSync(new URL(`./${name}.js`, import.meta.url), "utf8"), context);
  return context;
}

const id = "+YJgUyqf60g22RCG_HEhLQ==";

test("JOOX groups releases, ignores non-songs and does not assume VIP playback", () => {
  const song_info = { id, name: "A", vip_flag: 1, play_duration: 100, artist_list: [{ name: "B" }, { name: "C" }] };
  const { plugin, host } = load("joox", "", url => {
    assert.equal(url.searchParams.get("keyword"), "A & B");
    return { section_list: [{ item_list: [
      { singer: {} }, { song: [{ song_info: { ...song_info, id: "../bad" } }] },
      { song: [{ song_info: { ...song_info, is_playable: false } }, { song_info }, { song_info }] },
    ] }] };
  });
  const tracks = plugin.search("A & B", 3);
  assert.equal(tracks.length, 1);
  assert.equal(tracks[0].artist, "B / C");
  assert.equal(tracks[0].is_vip, true);
  assert.equal(tracks[0].extra.downloadable, "0");
  assert.equal(plugin.getStream(tracks[0], "high"), null);
  assert.equal(host.verificationRequired, true);
});

test("JOOX accepts only authorized full streams for the requested tier and track", () => {
  const cdn = "https://ak-hk.stream.music.joox.com/";
  const song = { id, play_url_list: ["https://joox.com.attacker.test/M800x.mp3", cdn + "C400a.m4a", cdn + "M800b.mp3?expires=1"] };
  const { plugin, host } = load("joox", "key=demo; country=hk; uid=100; usk=a+b", (url, opts) => {
    assert.equal(opts.follow_redirects, false);
    assert.equal(url.origin, "https://cache.api.joox.com");
    assert.equal(url.pathname, "/openjoox2/v1/track/" + id);
    assert.equal(url.searchParams.get("secret"), host.md5("democountry=hk&lang=zh_cn&lyric=1&fs=1&im=0&uid=100&usk=a%2Bb&id=%2BYJgUyqf60g22RCG_HEhLQ%3D%3D"));
    return song;
  });
  assert.equal(plugin.getStream({ id: "../bad" }, "high"), null);
  assert.equal(plugin.getStream({ id }, "high").url, song.play_url_list[2]);
  assert.equal(plugin.getStream({ id }, "standard").ext, "m4a");
  assert.equal(plugin.getStream({ id }, "lossless"), null);
  song.is_preview = true;
  assert.equal(plugin.getStream({ id }, "high"), null);
  assert.equal(host.preview, true);
});

test("Jamendo public links refresh their advertised stream without storing it", () => {
  const link = "https://www.jamendo.com/track/1718519/pearl-and-jade";
  let requests = 0;
  const { plugin, host } = load("jamendo", "", url => {
    assert.equal(url.href, "https://www.jamendo.com/track/1718519");
    return `<meta property="og:url" content="${link}">
      <meta itemprop="name" content="Pearl &amp; Jade">
      <meta property="og:title" content="Ghoster - Pearl &amp; Jade | Jamendo Music">
      <meta property="og:audio:secure_url" content="https://prod-1.storage.jamendo.com/?trackid=1718519&amp;format=mp31&amp;from=temporary${++requests}">`;
  });
  assert.equal(plugin.search("love").length, 0);
  assert.equal(host.verificationRequired, true);
  const [track] = plugin.search(link + "?language=en");
  assert.equal(track.artist, "Ghoster");
  assert.equal(track.title, "Pearl & Jade");
  assert.equal(track.extra.downloadable, "0");
  assert.doesNotMatch(JSON.stringify(track), /temporary/);
  const stream = plugin.getStream(track, "high");
  assert.equal(stream.quality, "standard");
  assert.match(stream.url, /&from=temporary2$/);
});

test("Jamendo separates streaming, download permission and API errors", () => {
  const item = { id: "23", name: "Song", audiodownload_allowed: false, audiodownload: "https://example.com/download" };
  const response = { headers: { code: 0 }, results: [item] };
  const { plugin, host } = load("jamendo", "client_id=sample; irrelevant=value", (url, opts) => {
    assert.equal(opts.follow_redirects, false);
    assert.equal(url.origin, "https://api.jamendo.com");
    assert.equal(url.searchParams.get("client_id"), "sample");
    assert.equal(url.searchParams.has("irrelevant"), false);
    if (url.searchParams.has("id")) assert.equal(url.searchParams.get("audioformat"), "flac");
    return response;
  });
  const [track] = plugin.search("Song");
  assert.equal(track.extra.downloadable, "0");
  assert.equal(plugin.getStream(track, "lossless"), null);
  item.audiodownload_allowed = true;
  item.audio = "https://prod-1.storage.jamendo.com/?trackid=23&format=flac";
  assert.equal(plugin.search("Song")[0].extra.downloadable, "1");
  assert.equal(plugin.getStream(track, "lossless").ext, "flac");
  item.audio = "https://prod-1.storage.jamendo.com@attacker.test/?format=flac";
  assert.equal(plugin.getStream(track, "lossless"), null);
  response.headers.code = 5;
  assert.equal(plugin.search("Song").length, 0);
  assert.equal(host.providerCode, 5);
});
