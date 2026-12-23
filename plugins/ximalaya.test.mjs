import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

function load(id, ...responses) {
  const requests = [];
  const host = {
    qs: params => new URLSearchParams(params).toString(),
    http({ url, anonymous, timeout_ms, follow_redirects }) {
      assert.equal(anonymous, true);
      assert.equal(timeout_ms, 5000);
      assert.equal(follow_redirects, false);
      assert.ok(responses.length, `Unexpected request: ${url}`);
      requests.push(new URL(url));
      return { status: 200, body: JSON.stringify(responses.shift()) };
    },
    isPreview: item => item.is_preview === true,
    previewOnly() { this.preview = true; return null; },
    unavailable(code) { this.providerCode = code; return null; },
  };
  const context = { host };
  vm.runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), 'utf8'), context);
  return { plugin: context.plugin, requests, host };
}

const episode = {
  id: 709788523, title: '小心蜜蜂', nickname: '宝宝巴士', album_title: '安全警长', duration: 116,
  is_paid: false, cover_path: 'http://imagev2.xmcdn.com/storages/AA/cover.jpeg!op_type=3&columns=180',
  play_path: 'https://example.org/audio?signature=temporary',
};
const audio = 'https://aod.cos.tx.xmcdn.com/storages/e371-audiofreehighqps/5F/C7/example-aacv2-48K.m4a';
const media = { id: episode.id, is_paid: false, isVipFirst: false, play_path_64: audio };

test('Ximalaya searches free episodes and resolves non-cacheable media only on demand', () => {
  const docs = [{ ...episode, is_paid: true }, { ...episode, isNoCopyright: true }, { ...episode, id: -1 }, episode];
  const { plugin, requests } = load('ximalaya', { response: { docs } }, media);
  const tracks = plugin.search('故事 & 音乐', 1);
  assert.equal(requests[0].searchParams.get('kw'), '故事 & 音乐');
  assert.equal(requests[0].searchParams.get('core'), 'track');
  assert.equal(tracks.length, 1);
  const [track] = tracks;
  assert.equal(track.artist, '宝宝巴士');
  assert.equal(track.album, '安全警长');
  assert.equal(track.duration_sec, 116);
  assert.equal(track.cover_url, 'https://imagev2.xmcdn.com/storages/AA/cover.jpeg');
  assert.equal(track.extra.track_view_url, 'https://www.ximalaya.com/sound/709788523');
  assert.equal(track.extra.downloadable, '0');
  assert.ok(!JSON.stringify(track).includes('signature'));
  assert.equal(plugin.getStream({ id: '../bad' }, 'standard'), null);
  assert.equal(plugin.getStream(track, 'high'), null);
  const stream = plugin.getStream(track, 'standard');
  assert.equal(requests[1].href, 'https://m.ximalaya.com/tracks/709788523.json');
  assert.equal(stream.url, audio);
  assert.equal(stream.ext, 'm4a');
  assert.equal(stream.cacheable, false);
});

test('Ximalaya rechecks access, identity, preview flags and the media host', () => {
  const track = { id: String(episode.id) };
  for (const changes of [
    { id: 1 }, { is_paid: true }, { isVipFirst: true }, { is_paid: undefined },
    { play_path_64: audio.replace('.com/', '.com@evil.example/') },
    { play_path_64: audio.replace('audiofree', 'audiopaid') },
  ]) {
    const { plugin, host } = load('ximalaya', { ...media, ...changes });
    assert.equal(plugin.getStream(track, 'standard'), null);
    assert.equal(host.preview, undefined);
  }
  const { plugin, host } = load('ximalaya', { ...media, is_preview: true });
  assert.equal(plugin.getStream(track, 'standard'), null);
  assert.equal(host.preview, true);
});

test('Qingting keeps only on-demand episodes and builds the official channel/program link', () => {
  const program = {
    id: 25702150, parent_id: 310880, parent_type: 'channel', type: 'program_ondemand',
    title: '故事', description: '来自专辑《普通话文艺朗诵》', cover: 'http://pic.qtfm.cn/2015/1216/abc.jpg!200',
    url_schema: 'https://evil.example/audio?signature=temporary',
  };
  const docs = [
    { ...program, type: 'channel_ondemand', title: '专辑' }, { ...program, parent_id: '../1' },
    program, { ...program, id: 2, cover: 'https://pic.qtfm.cn@evil.example/2015/abc.jpg' }, program,
  ];
  const { plugin, requests, host } = load('qingting', { errcode: 0, data: { data: { docs } } });
  const tracks = plugin.search('故事#1 & 2', 2);
  assert.equal(requests[0].searchParams.get('k'), '故事#1 & 2');
  assert.equal(requests[0].searchParams.get('include'), 'program');
  assert.equal(tracks.length, 2);
  const [track, second] = tracks;
  assert.equal(track.id, '310880_25702150');
  assert.equal(track.title, '故事');
  assert.equal(track.album, '普通话文艺朗诵');
  assert.equal(track.cover_url, 'https://pic.qtfm.cn/2015/1216/abc.jpg!200');
  assert.equal(second.cover_url, null);
  assert.equal(track.extra.track_view_url, 'https://www.qtfm.cn/channels/310880/programs/25702150/');
  assert.equal(track.extra.downloadable, '0');
  assert.ok(!JSON.stringify(track).includes('signature'));
  assert.equal(plugin.getStream(track, 'standard'), null);
  assert.equal(host.preview, undefined);
});
