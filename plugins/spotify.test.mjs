import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

function load(id, data, credential = '', status = 200) {
  const host = {
    cookie: () => credential,
    qs: args => new URLSearchParams(args).toString(),
    http(request) {
      this.request = request;
      this.httpStatus = status;
      return { status, body: JSON.stringify(data) };
    },
    previewOnly() { this.preview = true; return null; },
    unavailable(code) { this.providerCode = code; return null; },
  };
  const context = { host };
  runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), 'utf8'), context);
  return context;
}

test('Spotify uses OAuth only at its search endpoint and derives a trusted link', () => {
  const id = '2up3OPMp9Tb4dAKM2erWXQ';
  const item = {
    id, name: 'Track', artists: [{ name: 'A' }, { name: 'B' }], duration_ms: 180600,
    album: { name: 'Album', images: [{ url: 'https://i.scdn.co.evil.invalid/image/abc' }] },
    external_ids: { isrc: 'USUG11600976' }, external_urls: { spotify: 'https://evil.invalid' },
    preview_url: 'https://example.invalid/preview',
  };
  for (const credential of ['test-token', 'Bearer test-token']) {
    const { host, plugin } = load('spotify', { tracks: { items: [null, { ...item, id: '../bad' }, item] } }, credential);
    const results = plugin.search('A&B', 50);
    const request = host.request;
    const url = new URL(request.url);
    assert.equal(url.origin + url.pathname, 'https://api.spotify.com/v1/search');
    assert.deepEqual(Object.fromEntries(url.searchParams), { q: 'A&B', type: 'track', limit: '10', market: 'US' });
    assert.equal(request.headers.Authorization, 'Bearer test-token');
    assert.equal(request.anonymous, true);
    assert.equal(request.follow_redirects, false);
    assert.equal(results.length, 1);
    const [track] = results;
    assert.equal(track.extra.track_view_url, `https://open.spotify.com/track/${id}`);
    assert.equal(track.cover_url, null);
    assert.equal(track.artist, 'A / B');
    assert.equal(track.duration_sec, 181);
    assert.equal(track.isrc, item.external_ids.isrc);
    assert.doesNotMatch(JSON.stringify(track), /test-token|example\.invalid/);
    assert.equal(plugin.getStream(track, 'high'), null);
    assert.equal(host.preview, true);
  }
});

test('Spotify rejects absent credentials, cookie strings and header injection before HTTP', () => {
  for (const token of ['', 'sp_dc=abc', 'Bearer abc\r\nCookie: other']) {
    const { host, plugin } = load('spotify', null, token);
    assert.equal(plugin.search('Track', 1).length, 0);
    assert.equal(host.request, undefined);
    assert.equal(host.verificationRequired, true);
  }
});

test('Deezer discards signed previews and rejects invalid track IDs', () => {
  const cover = 'https://cdn-images.dzcdn.net/images/cover/134778e4c4f19ea71c82408300925a9a/500x500-000000-80-0-0.jpg';
  const item = {
    id: 136889400, title: 'Starboy', artist: { name: 'The Weeknd' }, duration: 230,
    album: { title: 'Starboy', cover_big: cover }, isrc: 'USUG11600976',
    link: 'https://evil.invalid', preview: 'https://example.invalid/signed',
  };
  const { host, plugin } = load('deezer', { data: [{ ...item, id: -1 }, item, { ...item, id: 1 }] });
  const results = plugin.search('Starboy', 1);
  assert.equal(host.request.url, 'https://api.deezer.com/search?q=Starboy&limit=1');
  assert.equal(host.request.anonymous, true);
  assert.equal(results.length, 1);
  const [track] = results;
  assert.equal(track.extra.track_view_url, 'https://www.deezer.com/track/136889400');
  assert.equal(track.id, '136889400');
  assert.equal(track.cover_url, cover);
  assert.equal(track.duration_sec, 230);
  assert.equal(track.isrc, item.isrc);
  assert.doesNotMatch(JSON.stringify(track), /signed/);
  assert.equal(plugin.getStream(track, 'lossless'), null);
  assert.equal(host.preview, true);
});

test('Catalog errors stay distinct from valid empty searches', () => {
  const deezer = load('deezer', { error: { code: 4 } });
  assert.equal(deezer.plugin.search('song').length, 0);
  assert.equal(deezer.host.providerCode, 4);
  const spotify = load('spotify', null, 'expired', 401);
  assert.equal(spotify.plugin.search('song').length, 0);
  assert.equal(spotify.host.httpStatus, 401);
  for (const id of ['spotify', 'deezer']) {
    const { plugin, host } = load(id, {}, 'token');
    assert.throws(() => plugin.search('song'), /Invalid .* catalog response/);
    assert.equal(plugin.getStream({ extra: {} }), null);
    assert.equal(host.preview, undefined);
  }
});
