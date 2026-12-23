import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

function load(id, ...responses) {
  const requests = [];
  const host = {
    qs: params => new URLSearchParams(params).toString(),
    http({ url, anonymous }) {
      assert.equal(anonymous, true);
      assert.ok(responses.length, `Unexpected request: ${url}`);
      requests.push(new URL(url));
      return { status: 200, body: JSON.stringify(responses.shift()) };
    },
    isPreview: item => item.preview === true,
    previewOnly() { this.preview = true; return null; },
    unavailable(code) { this.providerCode = code; return null; },
  };
  const context = { host };
  vm.runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), 'utf8'), context);
  return { plugin: context.plugin, requests, host };
}

const song = {
  id: 'G0wyE', title: 'Kliptown Empyrean', user: { name: 'Skrillex' }, duration: 226,
  access: { stream: true }, is_streamable: true, stream: { url: 'https://example.org/?signature=temporary' },
  artwork: { '480x480': 'https://v.monophonic.digital@evil.example/content/Qm123/480x480.jpg' },
};

test('Audius encodes the query, drops unsafe artwork and resolves the public API route', () => {
  const { plugin, requests } = load('audius', { data: [song] }, { data: song });
  const [track] = plugin.search('R&B #1', 1);
  assert.equal(requests[0].searchParams.get('query'), 'R&B #1');
  assert.equal(track.artist, 'Skrillex');
  assert.equal(track.extra.downloadable, '0');
  assert.equal(track.cover_url, null);
  assert.ok(!JSON.stringify(track).includes('signature'));
  assert.equal(plugin.getStream(track, 'high'), null);
  assert.equal(plugin.getStream({ id: '../bad' }, 'standard'), null);
  assert.equal(plugin.getStream(track, 'standard').url, 'https://api.audius.co/v1/tracks/G0wyE/stream?app_name=Music1');
});

test('Audius rejects gated tracks even if access changed after search', () => {
  const denied = { ...song, access: { stream: false }, is_stream_gated: true };
  const { plugin, host } = load('audius', { data: [denied] }, { data: denied },
    { data: { ...denied, preview: { url: 'https://example.org/preview' } } });
  assert.equal(plugin.search('skrillex', 2).length, 0);
  assert.equal(plugin.getStream(song, 'standard'), null);
  assert.equal(host.providerCode, 403);
  assert.equal(plugin.getStream(song, 'standard'), null);
  assert.equal(host.preview, true);
});

test('ccMixter selects a local MP3, parses play time and revalidates stored links', () => {
  const url = 'https://ccmixter.org/content/artist/artist_-_Song.mp3';
  const { plugin } = load('ccmixter', [{
    upload_id: 71603, upload_name: 'Song', user_name: 'artist', files: [
      { download_url: 'https://elsewhere.example/file.mp3' },
      { download_url: url, file_format_info: { ps: '3:09' }, file_is_remote: 0 },
    ],
  }]);
  const [track] = plugin.search('love', 5);
  assert.equal(track.id, '71603');
  assert.equal(track.duration_sec, 189);
  assert.equal(track.extra.downloadable, '1');
  assert.equal(plugin.getStream(track, 'standard').url, url);
  for (const link of [url + '?signature=temporary', url.replace('/artist/', '/../'), url.replace('.org/', '.org.evil/')]) {
    track.extra.download_url = link;
    assert.equal(plugin.getStream(track, 'standard'), null);
  }
});
