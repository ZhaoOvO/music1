import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

function fixture(...replies) {
  const requests = [];
  const host = {
    cookie: () => '', qs: params => new URLSearchParams(params).toString(),
    http({url, body}) {
      requests.push(body ? JSON.parse(body) : new URL(url));
      const reply = replies.shift();
      return {status: typeof reply === 'number' ? reply : 200, body: JSON.stringify(reply)};
    },
  };
  const context = {host};
  vm.runInNewContext(readFileSync(new URL('./qq.js', import.meta.url), 'utf8'), context);
  return {plugin: context.plugin, requests};
}

const song = {mid: '003abc', id: 42, name: '晴天', album: {name: '叶惠美'}};
const link = 'https://y.qq.com/n/ryqq/songDetail/003abc?id=123';

test('QQ song links resolve MID or numeric ID via song detail, never via keyword or playlist', () => {
  const detail = {req_0: {data: {track_info: song}}};
  const {plugin, requests} = fixture(detail, detail);
  assert.equal(plugin.search(link)[0].id, '003abc');
  assert.equal(plugin.search('https://i.y.qq.com/v8/playsong.html?songid=42')[0].title, '晴天');
  assert.equal(requests[0].req_0.method, 'get_song_detail_yqq');
  assert.deepEqual(requests[0].req_0.param, {song_mid: '003abc'});
  assert.deepEqual(requests[1].req_0.param, {song_id: 42});
  assert.throws(() => plugin.getPlaylistDetail(link), /链接/);
  assert.throws(() => plugin.getPlaylistDetail('https://other.test/playlist/42'), /链接/);
  assert.throws(() => plugin.search('https://y.qq.com/n/ryqq/playlist/42'), /链接/);
  assert.equal(requests.length, 2);
  assert.throws(() => fixture({req_0: {code: 401, data: detail.req_0.data}}).plugin.search(link), /单曲/);
});

test('QQ separates charts, mobile playlists, numerical IDs and album IDs', () => {
  const playlist = {cdlist: [{songlist: [song]}]};
  const {plugin, requests} = fixture({detail: {data: {songInfoList: [song]}}}, playlist, playlist,
    {req_0: {data: {songList: [{songInfo: song}]}}});
  assert.equal(plugin.getPlaylistDetail('top:42').id, 'top:42');
  assert.equal(requests[0].detail.param.topId, 42);
  assert.equal(plugin.getPlaylistDetail('42').tracks[0].title, '晴天');
  plugin.getPlaylistDetail('https://i.y.qq.com/n2/m/share/details/taoge.html?id=73');
  assert.equal(requests[2].searchParams.get('disstid'), '73');
  assert.equal(plugin.getPlaylistDetail('https://y.qq.com/n/ryqq/albumDetail/003abc').name, '叶惠美');
  assert.equal(requests[3].req_0.param.albumMid, '003abc');
});

test('QQ refuses denied, private and missing playlists and charts', () => {
  for (const reply of [503, {code: 100, cdlist: [{songlist: [song]}]}, {cdlist: []}, {cdlist: [{}]}]) {
    assert.throws(() => fixture(reply).plugin.getPlaylistDetail('42'), /\[用户提示\].*歌单/);
  }
  assert.throws(() => fixture({detail: {code: 1}}).plugin.getPlaylistDetail('top:42'), /榜单/);
});
