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
      const data = responses.shift();
      return { status: 200, body: typeof data === 'string' ? data : JSON.stringify(data) };
    },
  };
  const context = { host };
  vm.runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), 'utf8'), context);
  return { plugin: context.plugin, requests };
}

const song = {
  type: 'song', title: 'Love &quot;Again&quot;', perma_url: 'https://www.jiosaavn.com/song/love-again/KQAMSzZ,f3I',
  image: 'https://c.saavncdn.com/123/Love-150x150.jpg',
  more_info: {
    duration: '205', album: 'R&amp;B', artistMap: { primary_artists: [{ name: 'Alice' }, { name: 'Bob' }] },
    encrypted_media_url: 'protected', vlink: 'https://example.org/?signature=temporary',
  },
};

test('JioSaavn decodes song metadata without exposing protected or preview URLs', () => {
  const { plugin, requests } = load('jiosaavn', { results: [
    { ...song, type: 'album' }, { ...song, perma_url: song.perma_url + '?signature=temporary' }, song, song,
  ] });
  const tracks = plugin.search('R&B #1', 1);
  assert.equal(requests[0].searchParams.get('q'), 'R&B #1');
  assert.equal(tracks.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(tracks[0])), {
    id: 'KQAMSzZ,f3I', source: 'jiosaavn', title: 'Love "Again"', artist: 'Alice, Bob', album: 'R&B',
    duration_sec: 205, cover_url: song.image, isrc: null, extra: { track_view_url: song.perma_url, downloadable: '0' },
  });
  assert.equal(plugin.getStream(tracks[0]), null);
});

test('JioSaavn uses only the official share token and checks the returned song', () => {
  const { plugin, requests } = load('jiosaavn', { songs: [{ ...song, image: song.image + '?key=temporary' }] }, { songs: [song] });
  assert.equal(plugin.search(song.perma_url.replace('.com/', '.com.evil/')).length, 0);
  const [track] = plugin.search(song.perma_url + '?key=temporary');
  assert.equal(track.cover_url, null);
  assert.equal(requests[0].searchParams.get('token'), 'KQAMSzZ,f3I');
  assert.ok(!requests[0].href.includes('temporary'));
  assert.equal(plugin.search(song.perma_url.replace('KQAMSzZ,f3I', 'Kj4bAhdDZ3Y')).length, 0);
});

const id = '538ab4ae-3ace-4abf-95f9-be0bed53b65d';
const url = 'https://suno.com/song/' + id;
const image = `https://cdn2.suno.ai/image_${id}.jpeg`;

test('Suno resolves genre aliases through the public library and reads only song JSON-LD', () => {
  const song = { '@type': 'MusicRecording', name: 'Night Songs', duration: 'PT3M7S', url };
  const items = [{ ...song, '@type': 'MusicAlbum' }, { ...song, url: url.replace('.com/', '.com.evil/') }, song, song];
  const list = { '@type': 'ItemList', itemListElement: items.map(item => ({ item })) };
  const { plugin, requests } = load('suno', '<a href="/music-library/genres/lofi">Lo-fi Music</a>',
    `<img src="${image}"><script>throw Error()</script><script type="application/ld+json">${JSON.stringify(list)}</script>`);
  const tracks = plugin.search('Lo-fi', 1);
  assert.equal(requests[1].href, 'https://suno.com/music-library/genres/lofi');
  assert.equal(tracks.length, 1);
  assert.equal(tracks[0].duration_sec, 187);
  assert.equal(tracks[0].cover_url, image);
  assert.equal(tracks[0].extra.track_view_url, url);
  assert.equal(tracks[0].extra.downloadable, '0');
});

test('Suno accepts only matching, completed public clips and never stores playback URLs', () => {
  const clip = {
    id, status: 'complete', is_public: true, title: 'A Song', display_name: 'Artist', metadata: { duration: 56.8 },
    image_url: image + '?signature=temporary', audio_url: 'https://example.org/?signature=temporary',
  };
  const { plugin, requests } = load('suno', clip, { ...clip, is_public: false }, { ...clip, id: 'wrong' }, { ...clip, status: 'queued' });
  assert.equal(plugin.search(url + '/../other').length, 0);
  assert.equal(plugin.search(url.replace('.com/', '.com.evil/')).length, 0);
  const [track] = plugin.search(url + '?signature=temporary');
  assert.equal(requests[0].href, `https://studio-api.prod.suno.com/api/clip/${id}/`);
  assert.equal(track.artist, 'Artist');
  assert.equal(track.duration_sec, 57);
  assert.ok(!JSON.stringify(track).includes('temporary'));
  assert.equal(plugin.getStream(track), null);
  for (let i = 0; i < 3; i++) assert.equal(plugin.search(url).length, 0);
});
