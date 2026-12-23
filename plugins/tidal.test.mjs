import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

function load(id, data, credential = '', status = 200) {
  const host = {
    cookie: () => credential,
    qs: params => new URLSearchParams(params).toString(),
    http(request) {
      this.request = request;
      this.httpStatus = status;
      return { status, body: typeof data === 'string' ? data : JSON.stringify(data) };
    },
    previewOnly() { this.preview = true; return null; },
  };
  const context = { host };
  runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), 'utf8'), context);
  return context;
}

test('TIDAL resolves ranked JSON:API relationships, including same-ID resources of other types', () => {
  const track = { type: 'tracks', id: '123' };
  const album = { type: 'albums', id: '123' };
  const art = { type: 'artworks', id: '123' };
  const artists = [{ type: 'artists', id: '2' }, { type: 'artists', id: '1' }];
  const cover = 'https://resources.tidal.com/images/1a/2b/3c/640x640.jpg';
  const { plugin, host } = load('tidal', {
    data: [{ relationships: { tracks: { data: [{ ...track, id: '../' }, track, { ...track, id: '9' }] } } }],
    included: [
      { ...track, id: '9', attributes: { title: 'Second' } },
      { ...artists[1], attributes: { name: 'B' } }, { ...artists[0], attributes: { name: 'A' } },
      { ...track, attributes: { title: 'First', duration: 'PT1H3M0.75S', isrc: 'USUG11600976' },
        relationships: { artists: { data: artists }, albums: { data: [album] } } },
      { ...album, attributes: { title: 'Release' }, relationships: { coverArt: { data: [art] } } },
      { ...art, attributes: { files: [{ href: cover + '?signed' }, { href: cover.replace('640x640', '80x80') }, { href: cover }] } },
    ],
  }, 'Bearer user-token');
  const results = plugin.search('A & B', 1);
  const url = new URL(host.request.url);
  assert.equal(url.origin + url.pathname, 'https://openapi.tidal.com/v2/searchResults');
  assert.equal(url.searchParams.get('filter[query]'), 'A & B');
  assert.equal(url.searchParams.get('include'), 'tracks.artists,tracks.albums.coverArt');
  assert.equal(results.length, 1);
  const [item] = results;
  assert.equal(item.extra.track_view_url, 'https://tidal.com/track/123');
  assert.equal(item.artist, 'A / B');
  assert.equal(item.album, 'Release');
  assert.equal(item.cover_url, cover);
  assert.equal(item.duration_sec, 3781);
  assert.equal(plugin.getStream(item), null);
  assert.doesNotMatch(JSON.stringify(item), /user-token|signed/);
});

test('SoundCloud accepts only public track URNs with clean permalinks and never stores private URLs', () => {
  const item = {
    urn: 'soundcloud:tracks:abc_42', title: 'Track', sharing: 'public', duration: 61234,
    permalink_url: 'https://soundcloud.com/some-user/a-track', metadata_artist: 'Artist', user: { username: 'Account' },
    artwork_url: 'https://i1.sndcdn.com.evil.invalid/artworks-a.jpg', secret_uri: 'private', stream_url: 'signed',
  };
  const { host, plugin } = load('soundcloud', { collection: [
    { ...item, sharing: 'private' }, { ...item, urn: 'soundcloud:playlists:1' },
    { ...item, permalink_url: item.permalink_url + '?secret_token=x' },
    { ...item, permalink_url: 'https://soundcloud.com.evil.invalid/user/track' },
    item, { ...item, urn: 'soundcloud:tracks:123', access: 'preview' },
  ] }, 'OAuth user-token');
  const tracks = plugin.search('a & b');
  assert.equal(host.request.url, 'https://api.soundcloud.com/tracks?q=a+%26+b&limit=25&linked_partitioning=true');
  assert.equal(tracks.length, 2);
  assert.equal(tracks[0].id, 'abc_42');
  assert.equal(tracks[0].extra.track_view_url, item.permalink_url);
  assert.equal(tracks[0].artist, 'Artist');
  assert.equal(tracks[0].duration_sec, 61);
  assert.equal(tracks[0].cover_url, null);
  assert.doesNotMatch(JSON.stringify(tracks), /private|signed|user-token/);
  assert.equal(plugin.getStream(tracks[0]), null);
  assert.equal(host.preview, undefined);
  assert.equal(plugin.getStream(tracks[1]), null);
  assert.equal(host.preview, true);
});

test('OAuth credentials stay in the expected API header, including when authorization fails', () => {
  for (const [id, prefix] of [['tidal', 'Bearer'], ['soundcloud', 'OAuth']]) {
    for (const credential of ['', 'cookie=other', 'abc\r\nX-Header: injected']) {
      const { host, plugin } = load(id, null, credential);
      assert.equal(plugin.search('song').length, 0);
      assert.equal(host.request, undefined);
      assert.equal(host.verificationRequired, true);
    }
    for (const credential of ['user-token', `${prefix} user-token`]) {
      const { host, plugin } = load(id, 'denied', credential, 401);
      assert.equal(plugin.search('song').length, 0);
      assert.equal(host.request.anonymous, true);
      assert.equal(host.request.follow_redirects, false);
      assert.equal(host.request.headers.Authorization, `${prefix} user-token`);
      assert.doesNotMatch(host.request.url, /user-token/);
      assert.equal(host.httpStatus, 401);
    }
  }
});

test('Qobuz identifies a track rather than its album, skipping rows without track identifiers', () => {
  const cover = 'https://static.qobuz.com/images/covers/oc/jx/tuzhj8k94jxoc_230.jpg';
  const row = `<li><div class="ListItem"><img src="${cover}">
    <a href="/us-en/album/title/abc" class="ListItem__title" title="Song"> Song &amp; Dance </a>
    <p class="ListItem__artists">A&#039;s • B&#x20;Side</p>`;
  const { plugin, host } = load('qobuz', `${row}</div></li>${row}
    <button data-eqho--modules--purchase-modal-launcher-url-value="&#x2F;v4&#x2F;ajax&#x2F;purchase-modal&#x2F;track&#x2F;138834417"></button></div></li>`, 'not-needed');
  const [item] = plugin.search('song / dance');
  assert.equal(host.request.anonymous, true);
  assert.equal(host.request.url, 'https://www.qobuz.com/us-en/search/tracks/song%20%2F%20dance');
  assert.equal(host.request.headers, undefined);
  assert.equal(item.title, 'Song & Dance');
  assert.equal(item.artist, "A's");
  assert.equal(item.album, 'B Side');
  assert.equal(item.extra.track_view_url, 'https://open.qobuz.com/track/138834417');
  assert.equal(item.cover_url, cover);
  assert.equal(plugin.getStream(item), null);
});

test('Qobuz distinguishes no results from an unexpected HTML response', () => {
  const blank = load('qobuz', '<span class="EmptyStateTitle">No results for &quot;test&quot;</span>');
  assert.equal(blank.plugin.search('test').length, 0);
  const invalid = load('qobuz', '<title>Access denied</title>');
  assert.throws(() => invalid.plugin.search('test'), /Qobuz/);
});
