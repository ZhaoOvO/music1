import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

function load(id, ...responses) {
  const requests = [];
  const host = {
    qs: params => new URLSearchParams(params).toString(),
    cookie: () => 'session=test',
    isPreview: item => item.preview === true,
    unavailable(code) { this.providerCode = code; return null; },
    http(options) {
      assert.equal(options.anonymous, true);
      assert.equal(options.follow_redirects, false);
      assert.ok(responses.length, `Unexpected request: ${options.url}`);
      requests.push(options);
      const body = responses.shift();
      return { status: 200, body: typeof body === 'string' ? body : JSON.stringify(body) };
    },
  };
  const context = { host };
  vm.runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), 'utf8'), context);
  return { plugin: context.plugin, requests, host };
}

function page(...items) {
  const row = '1a:T3,svg5:' + JSON.stringify(['$', 'div', null, { list: items }]) + '\n';
  return [row.slice(0, 48), row.slice(48)].map(part =>
    `<script>self.__next_f.push(${JSON.stringify([1, part])})</script>`).join('');
}
const id = '2803805866198687238';
const episode = { voiceId: id, name: '故事', isPay: false, duration: 548, owner: '主播',
  voiceTrack: `http://cdn5.lizhi.fm/audio/2020/05/07/${id}_hd.mp3` };

test('Lizhi preserves 64-bit IDs across Flight frames and checks the episode again before playback', () => {
  const item = { ...episode, payFlag: 0, listenFirst: 0 };
  const { plugin, requests } = load('lizhi', page({ ...item, voiceId: '2', payFlag: 1 }, item), page(episode));
  const [track] = plugin.search('https://lizhi.fm/voicesheet/5043906196653294145?share=1', 1);
  assert.equal(track.id, id);
  assert.equal(track.extra.downloadable, '0');
  assert.equal(JSON.stringify(track).includes('mp3'), false);
  const stream = plugin.getStream(track, 'standard');
  assert.equal(requests[1].url, `https://www.lizhi.fm/voice/${id}`);
  assert.equal(stream.url, episode.voiceTrack.replace('http:', 'https:'));
  assert.equal(stream.cacheable, false);
});

test('Lizhi refuses paid, preview, unrelated and untrusted audio', () => {
  for (const change of [{ isPay: true }, { preview: true }, { voiceId: '11' },
    { voiceTrack: episode.voiceTrack.replace('lizhi.fm', 'lizhi.fm@evil.example') },
    { voiceTrack: episode.voiceTrack.replace(id, '12') }]) {
    const { plugin } = load('lizhi', page({ ...episode, ...change }));
    assert.equal(plugin.getStream({ id }, 'standard'), null);
    assert.equal(plugin.getStream({ id: '../123' }, 'standard'), null);
  }
});

test('Lanren confines the session to keyword search and excludes non-book entities', () => {
  const book = { entityType: 1, id: 50678018, name: '三体', announcer: '主播' };
  const { plugin, requests, host } = load('lrts', { data: { bookAlbums: [
    { ...book, entityType: 2 }, { ...book, id: '../123' }, book,
  ] } }, { status: 485, data: {} });
  const [track] = plugin.search('三体 & 科幻', 1);
  assert.equal(track.extra.track_view_url, 'https://www.lanrentingshu.com/book/50678018');
  assert.equal(plugin.getStream(track), null);
  assert.equal(new URL(requests[0].url).searchParams.get('keyword'), '三体 & 科幻');
  assert.equal(requests[0].headers.Cookie, 'session=test');
  assert.equal(plugin.search('三体').length, 0);
  assert.equal(host.providerCode, 485);
});

test('Lanren legacy links use public metadata without sending credentials or query strings', () => {
  const { plugin, requests } = load('lrts', { info: { bookId: 50678018, bookName: '三体', duration: 172157 } });
  const [book] = plugin.search('https://www.lrts.me/book/50678018?tracking=1');
  assert.equal(book.duration_sec, 172157);
  assert.equal(requests[0].url, 'https://www.lanrentingshu.com/api/seo/entity/book/50678018?page=1');
  assert.equal(requests[0].headers.Cookie, undefined);
  assert.equal(plugin.search('https://www.lrts.me@evil.example/book/50678018').length, 0);
});
