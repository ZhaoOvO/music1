import assert from "node:assert/strict";
import test from "node:test";
import { activeLyric, lyricRows, parseLyrics, seekSeconds, sungPercent } from "./lyricTiming.ts";
import { lyricBounds } from "./lyricBounds.ts";

test("portrait and landscape stay reachable on a scaled secondary display", () => {
  const area = { position: { x: -1536, y: 48 }, size: { width: 1536, height: 900 } };
  assert.deepEqual(lyricBounds(area, 1.25, true, 640), { x: -280, y: 98, width: 265, height: 800 });
  assert.deepEqual(lyricBounds(area, 1.25, false, 640), { x: -1168, y: 683, width: 800, height: 225 });
  assert.deepEqual(lyricBounds(area, 1.25, true, 1120, { x: -8, y: 830 }), { x: -265, y: 48, width: 265, height: 900 });
  assert.deepEqual(lyricBounds(area, 1.25, false, 1280, { x: -2500, y: -15 }), { x: -1536, y: 48, width: 1536, height: 225 });
});

test("global offset affects all repeat stamps; inline timing and metadata stay out of text", () => {
  const lines = parseLyrics({
    lrc: "[ar:作者]\r\n[01:02.34][00:00.1]<220,90,0>重<00:00.25>复\n[offset:+200]\n[00:05.000]  ",
    trans_lrc: "[offset:-40]\n[01:02:100]repeat",
  });
  assert.deepEqual(lines, [
    { ms: -100, text: "重复" },
    { ms: 62140, text: "重复", translation: "repeat" },
  ]);
  assert.equal(seekSeconds(lines[0], 0), 0);
});

test("nearby lines do not reuse or steal a translation; seek inverts manual advance", () => {
  const lines = parseLyrics({
    lrc: "[00:04.2]三\n[00:03.0]一\n[00:03.3]二\n[00:04.2]third",
    trans_lrc: "[00:03.28]second",
  });
  assert.deepEqual(lines.map(line => line.translation), [undefined, "second", "third"]);
  assert.equal(activeLyric(lines, 2.79, 200), -1);
  assert.equal(activeLyric(lines, 3.1, 200), 1);
  assert.equal(seekSeconds(lines[1], 200), 3.1);
  assert.equal(activeLyric(lines, 4.3, -200), 1);
  assert.equal(activeLyric(lines, 4.4, -200), 2);
});

test("karaoke respects absolute and relative word times, pauses and seeks", () => {
  const lines = parseLyrics({
    lrc: "[offset:100]\n[00:02]<00:02.00>海<00:02.40>岸<00:03>\n[00:04]<0,300,0>东<500,500,0>风",
    roma_lrc: "[00:01.9]hai an",
  });
  assert.deepEqual(lines[0].words, [{ text: "海", ms: 1900, end: 2300 }, { text: "岸", ms: 2300, end: 2900 }]);
  assert.deepEqual(lines[1].words, [{ text: "东", ms: 3900, end: 4200 }, { text: "风", ms: 4400, end: 4900 }]);
  assert.equal(lines[0].romanization, "hai an");
  assert.deepEqual([1900, 2100, 2400, 1600].map(t => sungPercent(t, 1900, 2300)), [0, 50, 100, 0]);
});

test("desktop rows switch language, preserve alternation and never repeat the last verse", () => {
  const lines = parseLyrics({ lrc: "[00:01]A\n[00:02]B\n[00:03]C", trans_lrc: "[00:01]甲", roma_lrc: "[00:01]a" });
  assert.equal(lyricRows(lines, -1, 1, true).secondary, "A");
  assert.equal(lyricRows(lines, 0, 1, true).secondary, "甲");
  assert.equal(lyricRows(lines, 0, 1, false).secondary, "B");
  assert.equal(lyricRows(lines, 0, 2, true).secondary, undefined);
  assert.equal(lyricRows(lines, 0, 4, true).secondary, "a");
  assert.deepEqual(lyricRows(lines, 1, 3, true), { line: lines[1], secondary: "C", reverse: true });
  assert.equal(lyricRows(lines, 2, 3, true).secondary, undefined);
});
