import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

function fixture(...replies) {
  const requests = [];
  const host = {
    cookie: () => '', qs: params => new URLSearchParams(params).toString(),
    isPreview: v => v?.is_preview, md5: () => 'signature',
    http({url, headers}) {
      requests.push({url: new URL(url), headers});
      const reply = replies.shift();
      return {status: typeof reply === 'number' ? reply : 200, body: JSON.stringify(reply)};
    },
  };
  const context = {host};
  vm.runInNewContext(readFileSync(new URL('./bilibili.js', import.meta.url), 'utf8'), context);
  return {plugin: context.plugin, requests};
}

const bvid = 'BV1xx411c7mD';
const video = {bvid, aid: 42, cid: 7, title: '晴天', owner: {name: '作者'}, pic: '//i.test/video.jpg'};
const link = `https://www.bilibili.com/video/${bvid}/?p=2&fid=99`;
const device = {data: {b_3: 'device'}};
const nav = {data: {wbi_img: {img_url: 'a'.repeat(32), sub_url: 'b'.repeat(32)}}};
const play = {data: {dash: {audio: [
  {base_url: 'https://a.bilivideo.com/high', bandwidth: 192000, backup_url: ['https://b.bilivideo.com/high']},
  {base_url: 'https://a.bilivideo.com/standard', bandwidth: 128000},
]}}};

test('Bilibili video links keep the selected part and CID without a keyword search or playlist lookup', () => {
  const {plugin, requests} = fixture(device, {data: {...video, pages: [{cid: 7}, {cid: 8, duration: 80}]}}, nav, play);
  assert.throws(() => plugin.getPlaylistDetail(link), /链接/);
  assert.throws(() => plugin.getPlaylistDetail('https://evil.test/?fid=42'), /链接/);
  const [track] = plugin.search(link);
  assert.equal(track.extra.cid, '8');
  assert.equal(track.duration_sec, 80);
  assert.equal(track.cover_url, 'https://i.test/video.jpg');
  assert.equal(requests[1].url.searchParams.get('bvid'), bvid);
  assert.equal(plugin.getStream(track, 'standard').quality, 'standard');
  assert.equal(requests[3].url.searchParams.get('cid'), '8');
  assert.equal(requests.length, 4);
});

test('DASH falls back within the requested quality and reuses the device, key, CID and renditions', () => {
  const {plugin, requests} = fixture(device, {data: video}, nav, play, play);
  const track = {id: bvid};
  for (const level of ['hires', 'lossless', 'high', 'standard']) {
    const stream = plugin.getStream(track, level);
    assert.equal(stream.quality, level === 'standard' ? 'standard' : 'high');
    if (level !== 'standard') assert.equal(stream.backup_urls[0], 'https://b.bilivideo.com/high');
    assert.equal(stream.headers.Cookie, undefined);
  }
  assert.equal(plugin.getStream({id: bvid, extra: {cid: '9'}}, 'high').quality, 'high');
  assert.deepEqual(requests.map(r => r.url.pathname.split('/').pop()), ['spi', 'view', 'nav', 'playurl', 'playurl']);
  assert.equal(requests[3].url.searchParams.get('fnval'), '4048');
  assert.equal(requests[4].url.searchParams.get('cid'), '9');
  assert.equal(requests[4].headers.Cookie, 'buvid3=device');
});

test('Bilibili fetches all favorite pages, counting unavailable rows and upgrading both covers', () => {
  const info = {title: '收藏', media_count: 21, cover: '//i.test/list.jpg'};
  const medias = Array.from({length: 20}, (_, i) => i ? {bvid: `BV${i}`} : {});
  const last = {bvid, cid: 7, cover: 'http://i.test/last.jpg'};
  const {plugin, requests} = fixture({data: {info, medias}}, {data: {medias: [last], has_more: false}});
  const list = plugin.getPlaylistDetail('https://space.bilibili.com/123/favlist?ftype=create&fid=42');
  assert.equal(list.id, '42');
  assert.equal(list.track_count, 20);
  assert.equal(list.tracks.at(-1).id, bvid);
  assert.equal(list.tracks.at(-1).extra.cid, '7');
  assert.equal(list.tracks.at(-1).cover_url, 'https://i.test/last.jpg');
  assert.equal(list.cover_url, 'https://i.test/list.jpg');
  assert.deepEqual(requests.map(r => r.url.searchParams.get('pn')), ['1', '2']);
});

test('Bilibili fails closed on inaccessible or missing favorites, including a failed second page', () => {
  for (const reply of [403, {code: -403, data: {info: {}, medias: []}}, {data: {}}, {data: {info: {}}}]) {
    assert.throws(() => fixture(reply).plugin.getPlaylistDetail('42'), /\[用户提示\].*收藏夹/);
  }
  const {plugin} = fixture({data: {info: {title: '收藏'}, medias: [video], has_more: true}}, 500);
  assert.throws(() => plugin.getPlaylistDetail('https://www.bilibili.com/medialist/play/ml42'), /收藏夹/);
});
