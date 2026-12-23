import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

function load(id, ...responses) {
  const requests = [];
  const host = {
    qs: params => new URLSearchParams(params).toString(),
    http({ url, anonymous, timeout_ms }) {
      assert.equal(anonymous, true);
      assert.equal(timeout_ms, 5000);
      assert.ok(responses.length, `Unexpected request: ${url}`);
      requests.push(new URL(url));
      return { status: 200, body: JSON.stringify(responses.shift()) };
    },
    unavailable(code) { this.providerCode = code; return null; },
  };
  const context = { host };
  vm.runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), 'utf8'), context);
  return { plugin: context.plugin, requests, host };
}

test('StreetVoice selects public songs and constructs safe artist-scoped links', () => {
  const song = {
    id: 584694, type: 'song', public: true, enable: true, name: 'Oh, my love', length: 257,
    user: { username: 'junepan', profile: { nickname: 'June Pan' } }, album: { name: 'Milkomeda' },
    image: 'https://akstatic.streetvoice.com/music_albums/ju/ne/junepan/cover.jpg?signature=temporary',
  };
  const { plugin, requests } = load('streetvoice', { results: [
    { ...song, public: false }, { ...song, is_blocked: true }, { ...song, type: 'playlist' },
    { ...song, user: { username: '../path' } }, { ...song, id: '1?extra' }, song, { ...song, id: 2 },
  ] });
  const tracks = plugin.search('R&B #1', 1);
  assert.equal(requests[0].searchParams.get('q'), 'R&B #1');
  assert.equal(requests[0].searchParams.get('type'), 'song');
  assert.equal(tracks.length, 1);
  const [track] = tracks;
  assert.equal(track.artist, 'June Pan');
  assert.equal(track.duration_sec, 257);
  assert.equal(track.cover_url, song.image.split('?')[0]);
  assert.equal(track.extra.track_view_url, 'https://streetvoice.com/junepan/songs/584694/');
  assert.equal(track.extra.downloadable, '0');
  assert.equal(plugin.getStream(track, 'standard'), null);
});

test('MOOV searches products, excludes video and reports provider errors', () => {
  const song = {
    productId: 'VAUN00195105', productType: 'AUDIO', productTitle: 'Love Story', artist: 'Taylor Swift',
    albumTitle: 'Fearless', image: 'https://images.sysapi.mtg.now.com@evil.example/mposter/album/l/VAUN00018637A_l.jpg',
  };
  const { plugin, requests, host } = load('moov', { resultCode: '0', dataObject: { primarySearch: [
    { ...song, productType: 'VIDEO' }, { ...song, productId: 'ABC12345&key=value' }, song,
  ] } }, { resultCode: '99', dataObject: null });
  const tracks = plugin.search('love & peace', 60);
  assert.equal(requests[0].searchParams.get('value'), 'love & peace');
  assert.equal(requests[0].searchParams.get('type'), 'product');
  assert.equal(requests[0].searchParams.get('count'), '40');
  assert.equal(tracks.length, 1);
  const [track] = tracks;
  assert.equal(track.title, 'Love Story');
  assert.equal(track.cover_url, null);
  assert.equal(track.extra.track_view_url, 'https://moov.hk/share/appshare.jsp?pageid=121&profileId=VAUN00195105');
  assert.equal(track.extra.downloadable, '0');
  assert.equal(plugin.getStream(track, 'standard'), null);
  assert.equal(plugin.search('invalid').length, 0);
  assert.equal(host.providerCode, '99');
});

test('Bodian resolves only official share IDs without forwarding or persisting other parameters', () => {
  const song = { id: 215257, name: '反方向的钟', artist: '周杰伦', duration: 258,
    albumPic: 'http://img2.kuwo.cn/star/albumcover/120/s4s32/71/2716993423.jpg' };
  const { plugin, requests } = load('bodian', { errorcode: 0, songs: [song] }, { songs: [{ ...song, id: 123 }] });
  const base = 'https://h5app.kuwo.cn/m/bodian/playMusic.html?';
  for (const bad of ['love', base + 'musicId=123/abc', base + 'musicId=215257%26id',
    base.replace('.cn/', '.cn.evil.example/') + 'musicId=215257']) {
    assert.equal(plugin.search(bad).length, 0);
  }
  const [track] = plugin.search(base + 'uid=456&musicId=215257&opusId=789');
  assert.equal(requests[0].href, 'https://musicpay.kuwo.cn/music.pay?op=query&action=play&ids=215257');
  assert.equal(track.title, song.name);
  assert.equal(track.cover_url, song.albumPic.replace('http:', 'https:'));
  assert.equal(track.extra.track_view_url, base + 'musicId=215257');
  assert.equal(track.extra.downloadable, '0');
  assert.equal(plugin.getStream(track, 'standard'), null);
  assert.equal(plugin.search(base + 'musicId=215257').length, 0);
});
