import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

function fixture(...replies) {
  const requests = [];
  const host = {
    cookie: () => '', md5: () => '',
    aes128EcbHex: (_, plain) => plain.split('-36cd479b6b5-')[1],
    http({url, body}) {
      requests.push({path: new URL(url).pathname, data: JSON.parse(new URLSearchParams(body).get('params'))});
      const reply = replies.shift();
      return {status: typeof reply === 'number' ? reply : 200, body: JSON.stringify(reply)};
    },
  };
  const context = {host};
  vm.runInNewContext(readFileSync(new URL('./netease.js', import.meta.url), 'utf8'), context);
  return {plugin: context.plugin, requests};
}

const song = {id: 186016, name: '晴天', ar: [{name: '周杰伦'}]};
const link = 'https://music.163.com/#/song?id=186016';

test('NetEase song links fetch exactly one matching detail without forwarding sharing parameters', () => {
  const {plugin, requests} = fixture({code: 200, songs: [{id: 4, name: '其他'}, song]});
  const hits = plugin.search(link + '&userid=12345', 20);
  assert.equal(hits.length, 1);
  assert.equal(hits[0].id, '186016');
  assert.equal(hits[0].artist, '周杰伦');
  assert.equal(requests[0].path, '/eapi/v3/song/detail');
  assert.deepEqual(JSON.parse(requests[0].data.c), [{id: 186016}]);
  assert.ok(!JSON.stringify(requests).includes('userid'));
  assert.throws(() => plugin.getPlaylistDetail(link), /链接/);
  assert.throws(() => plugin.getPlaylistDetail('https://music.163.com.evil.test/playlist?id=186016'), /链接/);
  assert.throws(() => plugin.search('https://music.163.com/artist?id=186016'), /链接/);
  assert.equal(requests.length, 1);
  assert.throws(() => fixture({songs: [{id: 1, name: '错歌'}]}).plugin.search(link), /单曲/);
});

test('NetEase preserves numerical charts, fills incomplete playlists and uses the album endpoint', () => {
  const {plugin, requests} = fixture({playlist: {tracks: [song]}},
    {playlist: {trackIds: [{id: song.id}], tracks: []}}, {songs: [song]}, {album: {name: '叶惠美'}, songs: [song]});
  assert.equal(plugin.getPlaylistDetail('186016').tracks[0].title, '晴天');
  assert.equal(plugin.getPlaylistDetail('https://music.163.com/#/playlist?x=1&id=186016').track_count, 1);
  assert.equal(plugin.getPlaylistDetail('https://music.163.com/album?id=186016').name, '叶惠美');
  assert.deepEqual(requests.map(r => r.path), ['/eapi/v6/playlist/detail', '/eapi/v6/playlist/detail',
    '/eapi/v3/song/detail', '/eapi/v1/album/186016']);
});

test('NetEase refuses HTTP, private, missing and incomplete playlist responses', () => {
  for (const reply of [403, {code: 401, playlist: {tracks: [song]}}, {code: 200}, {playlist: {}},
    {playlist: {tracks: [], trackCount: 2}}, {playlist: {trackIds: [{id: 1}]}}]) {
    assert.throws(() => fixture(reply, 502).plugin.getPlaylistDetail('42'), /\[用户提示\].*歌单/);
  }
});
