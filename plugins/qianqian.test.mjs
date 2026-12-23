import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

function load(source, ...responses) {
  const calls = [];
  const host = {
    qs: params => new URLSearchParams(params).toString(),
    http(options) {
      assert.equal(options.anonymous, true);
      if (source === "fivesing") assert.equal(options.follow_redirects, false);
      calls.push(new URL(options.url));
      assert.ok(responses.length, "unexpected network request");
      const body = responses.shift();
      return { status: 200, body: typeof body === "string" ? body : JSON.stringify(body) };
    },
    isPreview: item => item.isPreview === 1,
    previewOnly() { this.preview = true; return null; },
    unavailable(code) { this.code = code; return null; },
  };
  const context = { host };
  runInNewContext(readFileSync(new URL(`./${source}.js`, import.meta.url), "utf8"), context);
  return { plugin: context.plugin, host, calls };
}

function page(id, more) {
  return `<script>window.__NUXT__=(function(a,b,$){return {data:[{songsData:{typeTrack:[{TSID:a,artist:[{name:b},{name:"乙"}],pic:"https://img01.dmhmusic.com/a.jpg",title:"a: \\"歌\\"",albumTitle:b,duration:199,afReplayGain:-.2,isVip:1,trail_audio_info:{path:"https://audio04.dmhmusic.com/clip.mp3?private"},lyric:"https:\\u002F\\u002Fstatic-qianqian.taihe.com/a.lrc"}],haveMore:${more}}}]}}("${id}","甲",-.1));</script>`;
}

test("千千 resolves Nuxt literals without exposing preview links or losing lyric metadata", () => {
  const { plugin, calls, host } = load("qianqian", page("T123", 1), page("T456", 0), "[00:01]歌词");
  const [first, second] = plugin.search("甲 & 乙", 3);
  assert.equal(calls[0].searchParams.get("word"), "甲 & 乙");
  assert.equal(calls[1].searchParams.get("pageNo"), "2");
  assert.equal(second.id, "T456");
  assert.equal(first.title, 'a: "歌"');
  assert.equal(first.artist, "甲 / 乙");
  assert.equal(first.is_vip, true);
  assert.ok(!JSON.stringify(first).includes("private"));
  assert.equal(plugin.getStream(first, "standard"), null);
  assert.equal(host.preview, true);
  assert.equal(plugin.getLyric(first).lrc, "[00:01]歌词");
  first.extra.lyric = "https://static-qianqian.taihe.com.evil.invalid/a.lrc";
  assert.equal(plugin.getLyric(first).lrc, "");
});

test("千千 rejects executable page data rather than evaluating it", () => {
  const { plugin, host } = load("qianqian", page("T123", 0).replace("199", "(host.ran=true)"));
  assert.throws(() => plugin.search("甲", 1), { name: "SyntaxError" });
  assert.equal(host.ran, undefined);
});

test("5sing does not send private links or credential-shaped queries over HTTP", () => {
  const { plugin, calls } = load("fivesing");
  for (const query of ["https://example.invalid/share?token=1", "mail@example.invalid", "session=123"]) {
    assert.equal(plugin.search(query, 1).length, 0);
  }
  assert.equal(calls.length, 0);
});

const audio = "https://wsaudiobssdlbig.kugou.com/bss/extname/wsaudio/";
const stream = data => ({ success: true, code: 1000, data: { songid: 123, songtype: "yc", ...data } });
const track = { id: "yc-123" };

test("5sing distinguishes originals, covers and backing tracks sharing a numeric ID", () => {
  const song = { songId: 123, status: 1, singer: "甲 &amp; 乙", songName: '<em class="keyword">海阔</em>天空' };
  const { plugin, calls } = load("fivesing",
    { list: [{ ...song, typeEname: "yc" }], pageInfo: { totalPages: 2 } },
    { list: [{ ...song, typeEname: "fc" }, { ...song, typeEname: "bz" }] });
  const tracks = plugin.search("海阔天空", 3);
  assert.deepEqual(Array.from(tracks, s => s.id), ["yc-123", "fc-123", "bz-123"]);
  assert.equal(tracks[0].title, "海阔天空");
  assert.equal(tracks[0].artist, "甲 & 乙");
  assert.equal(calls[1].searchParams.get("page"), "2");
});

test("5sing maps actual codec and avoids persisting expiring URLs", () => {
  const urls = { squrl: audio + "sq.mp3?expires=1", lqurl: audio + "lq.mp3" };
  const { plugin } = load("fivesing", stream(urls), stream(urls), stream({ squrl: audio + "sq.flac" }));
  assert.equal(plugin.getStream(track, "lossless").quality, "high");
  assert.equal(plugin.getStream(track, "standard").url, urls.lqurl);
  assert.equal(plugin.getStream(track, "lossless").quality, "lossless");
  assert.deepEqual(track, { id: "yc-123" });
});

test("5sing rejects forged IDs, credential-bearing hosts, unrelated songs and previews", () => {
  const { plugin, host } = load("fivesing",
    stream({ lqurl: "https://wsaudiobssdlbig.kugou.com@evil.invalid/music.mp3" }),
    stream({ songtype: "fc", lqurl: audio + "other.mp3" }),
    stream({ isPreview: 1, lqurl: audio + "clip.mp3" }),
    { success: false, code: 13 });
  assert.equal(plugin.getStream({ id: "yc-123&songtype=fc" }, "standard"), null);
  for (let i = 0; i < 3; i++) assert.equal(plugin.getStream(track, "standard"), null);
  assert.equal(host.preview, true);
  assert.equal(plugin.getStream(track, "high"), null);
  assert.equal(host.code, 13);
});

test("5sing prefers synced lyrics, otherwise reads only the lyric section", () => {
  const { plugin } = load("fivesing",
    { success: true, data: { ID: 123, SK: "yc", dynamicWords: "[00:05]歌" } },
    { success: true, data: {} }, "other<!--lrc-->一<br />二<!--lrc-->content");
  assert.equal(plugin.getLyric(track).lrc, "[00:05]歌");
  assert.equal(plugin.getLyric(track).lrc, "一\n二");
});
