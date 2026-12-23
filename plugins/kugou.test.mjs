import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

function fixture(id, ...responses) {
  const requests = [];
  const host = {
    qs: params => new URLSearchParams(params).toString(),
    http(req) {
      assert.equal(req.anonymous, true);
      assert.ok(!req.headers?.Cookie);
      requests.push(new URL(req.url));
      assert.ok(responses.length, "unexpected request");
      const reply = responses.shift();
      if (typeof reply === "number") return { status: reply, body: "" };
      return { status: 200, body: typeof reply === "string" ? reply : JSON.stringify(reply) };
    },
    isPreview: value => value?.is_preview === 1,
    previewOnly() { this.preview = true; return null; },
    unavailable(code) { this.code = Number(code); return null; },
  };
  const context = { host };
  vm.runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), "utf8"), context);
  return { plugin: context.plugin, host, requests };
}

const hash = "0123456789abcdef0123456789abcdef";
const kg = { id: hash, duration_sec: 180, extra: {} };
const backup = "https://sharefs.tx.kugou.com/music.mp3?token=temporary";

test("Kugou: fail over to catalog mirror and use only a trusted playInfo backup", () => {
  const song = { hash, songname: "雨声", singername: "纯音乐", album_id: 452, duration: 180,
    trans_param: { union_cover: "http://imge.kugou.com/cover/{size}/image.jpg" } };
  const { plugin, requests } = fixture("kugou", 503,
    { status: 1, data: { info: [{ ...song, hash: "bad" }, song, song] } },
    { status: 1, timeLength: 180, url: "https://sharefs.kugou.com@attacker.test/a", backup_url: [backup] });
  const tracks = plugin.search("雨声 & 雪", 1);
  assert.equal(tracks.length, 1);
  assert.equal(requests[1].hostname, "msearch.kugou.com");
  assert.equal(requests[1].searchParams.get("keyword"), "雨声 & 雪");
  assert.equal(tracks[0].cover_url, "https://imge.kugou.com/cover/400/image.jpg");
  assert.deepEqual({ ...tracks[0].extra }, { album_id: "452" });
  const stream = plugin.getStream(tracks[0], "lossless");
  assert.equal(requests[2].searchParams.get("hash"), hash);
  assert.equal(stream.url, backup);
  assert.equal(stream.quality, "standard");
});

test("Kugou: keep distinct trusted mirrors even when the main URL is present", () => {
  const url = "https://sharefs.kugou.com/main.mp3";
  const { plugin } = fixture("kugou", { status: 1, url, backup_url: [url, "https://bad.test/a", backup, backup] });
  const stream = plugin.getStream(kg);
  assert.equal(stream.url, url);
  assert.deepEqual([...stream.backup_urls], [backup]);
});

test("Kugou: no URL on invalid IDs, denials or clipped audio; discard mismatched LRC", () => {
  const { plugin, host } = fixture("kugou", { status: 0, errcode: 0, fail_process: 12, url: backup },
    { status: 1, timeLength: 60, url: backup }, `[hash:${"a".repeat(32)}]\n[00:01.00]wrong song`);
  assert.equal(plugin.getStream({ id: "hash&album_id=1" }), null);
  assert.equal(plugin.getStream(kg), null);
  assert.equal(host.code, 12);
  assert.equal(plugin.getStream(kg), null);
  assert.equal(host.preview, true);
  assert.equal(plugin.getLyric(kg).lrc, "");
});

const id = "600902000004450381";
const migu = { id, extra: { copyright_id: "60071209302", formats: "PQ,HQ,SQ" } };
const url = "https://freetyst.nf.migu.cn/audio.mp3?token=temporary";
const listen = data => ({ code: "000000", data: { url, ...data } });

test("Migu: preserve 18-digit IDs, skip VIP-only formats, resolve through the listen mirror", () => {
  const song = { songName: "Rain", contentId: id, copyrightId: "6005970A0R6", duration: 302,
    singerList: [{ name: "A" }, { name: "B" }], audioFormats: [{ formatType: "PQ" }, { formatType: "HQ", showTagsNew: ["vip"] }],
    lrcUrl: "https://d.musicapp.migu.cn/data/oss/resource/00/abc", url };
  const { plugin, requests } = fixture("migu", [song, song], 0, listen({ formatType: "PQ" }), "[00:00.00]Rain");
  const tracks = plugin.search("rain", 1);
  assert.equal(tracks.length, 1);
  const track = tracks[0];
  assert.equal(track.id, id);
  assert.equal(track.artist, "A / B");
  assert.ok(Object.values(track.extra).every(v => typeof v === "string" && !v.includes("://")));
  assert.equal(plugin.getStream(track, "high"), null);
  const stream = plugin.getStream(track, "standard");
  assert.equal(requests[2].hostname, "app.c.nf.migu.cn");
  assert.equal(requests[2].searchParams.get("contentId"), id);
  assert.equal(requests[2].searchParams.get("toneFlag"), "PQ");
  assert.equal(stream.url, url);
  assert.equal(stream.quality, "standard");
  assert.equal(plugin.getLyric(track).lrc, "[00:00.00]Rain");
});

test("Migu: never retry a region denial, play an audition or accept an off-domain stream", () => {
  const { plugin, host, requests } = fixture("migu", listen({ cannotCode: "440001" }),
    listen({ auditionsLength: "60" }), listen({ url: "https://nf.migu.cn.example.com/song.mp3" }), listen({ formatType: "PQ" }));
  assert.equal(plugin.getStream({ id, extra: { copyright_id: "?1" } }, "high"), null);
  assert.equal(plugin.getStream(migu, "standard"), null);
  assert.equal(host.code, 440001);
  assert.equal(requests.length, 1);
  assert.equal(plugin.getStream(migu, "high"), null);
  assert.equal(host.preview, true);
  assert.equal(plugin.getStream(migu, "high"), null);
  assert.equal(plugin.getStream(migu, "lossless").quality, "standard");
  assert.equal(requests.at(-1).searchParams.get("toneFlag"), "SQ");
});
