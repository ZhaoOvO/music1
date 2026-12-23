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
      const data = responses.shift();
      return { status: 200, body: typeof data === 'string' ? data : JSON.stringify(data) };
    },
    previewOnly() { this.preview = true; return null; },
  };
  const context = { host };
  vm.runInNewContext(readFileSync(new URL(`./${id}.js`, import.meta.url), 'utf8'), context);
  return { plugin: context.plugin, requests, host };
}

const record = {
  identifier: 'Blue_Piano-84', title: 'Blue Piano', creator: 'Ed Askew',
  collection: 'freemusicarchive', licenseurl: 'http://creativecommons.org/licenses/by-nc-sa/3.0/',
};
const song = { name: 'Ed_Askew_-_01_-_Piano_1.mp3', source: 'original', title: 'Piano 1', length: '41.01' };

test('FMA returns individual licensed original tracks, not archive releases or private files', () => {
  const { plugin, requests } = load('fma', { response: { docs: [record, { identifier: 'second' }] } }, {
    metadata: record, files: [
      { ...song, name: '../song.mp3' }, { ...song, name: 'secret.mp3', private: true },
      { ...song, name: 'copy.mp3', source: 'derivative' }, song,
    ],
  });
  const [track] = plugin.search('piano', 1);
  assert.match(requests[0].searchParams.get('q'), /collection:freemusicarchive.*title:"piano"/);
  assert.equal(requests[1].href, 'https://archive.org/metadata/Blue_Piano-84');
  assert.equal(track.title, 'Piano 1');
  assert.equal(track.album, 'Blue Piano');
  assert.equal(track.duration_sec, 41);
  assert.equal(track.extra.license, record.licenseurl);
  assert.equal(plugin.getStream(track, 'standard').url, `https://archive.org/download/Blue_Piano-84/${song.name}`);
  for (const id of ['../song.mp3', 'record/../song.mp3', 'record/song.mp3?token=x', 'record/%2Fsecret.mp3']) {
    assert.equal(plugin.getStream({ id }, 'standard'), null);
  }
});

test('FMA rejects non-collection and unlicensed metadata', () => {
  const { plugin } = load('fma', { response: { docs: [record, { identifier: 'other' }] } },
    { metadata: { ...record, collection: 'other' }, files: [song] },
    { metadata: { ...record, identifier: 'other', licenseurl: '' }, files: [song] });
  assert.equal(plugin.search('piano', 2).length, 0);
});

const preview = "<div data-mp3-url='https://opengameart.org/sites/default/files/part.mp3'></div>";
const files = '<div class="field field-name-field-art-files field-type-file">';

test('OpenGameArt uses the music category and resolves an attachment instead of a preview', () => {
  const url = 'https://opengameart.org/sites/default/files/haunting%20piano_0.mp3';
  const { plugin, requests } = load('opengameart',
    '<span class="art-preview-title"><a href="/content/vampires-piano">Vampire&#039;s Piano</a></span>' + preview,
    preview + files + `<a href="${url.replace('.org/', '.org.evil/') }" download="x"></a>` +
      `<a href="${url}" type="audio/mpeg; length=123" data-fid="42" target="_blank" download="song.mp3">song</a>`);
  const [track] = plugin.search('Piano & bass', 1);
  assert.equal(requests[0].searchParams.get('keys'), 'Piano & bass');
  assert.equal(requests[0].searchParams.get('field_art_type_tid[]'), '12');
  assert.equal(track.title, "Vampire's Piano");
  assert.equal(plugin.getStream({ id: '../bad' }, 'standard'), null);
  assert.equal(plugin.getStream(track, 'standard').url, url);
  assert.equal(requests[1].href, 'https://opengameart.org/content/vampires-piano');
});

test('OpenGameArt does not pass off archive previews as full recordings', () => {
  const { plugin, host } = load('opengameart', preview + files +
    '<a href="https://opengameart.org/sites/default/files/game.zip" download="game.zip"></a>');
  assert.equal(plugin.getStream({ id: 'game' }, 'standard'), null);
  assert.equal(host.preview, true);
});

test('Commons respects search rank, chooses transcodes over Opus, and revalidates persisted URLs', () => {
  const base = 'https://upload.wikimedia.org/wikipedia/commons/';
  const url = base + 'transcoded/8/84/Piano.ogg/Piano.ogg.mp3';
  const first = {
    index: 1, pageid: 1026920, ns: 6, title: 'File:Piano.ogg',
    videoinfo: [{
      duration: 6.18, url: base + '8/84/Piano.ogg',
      extmetadata: { Artist: { value: '<a href="//example.org">Alice &amp; Bob</a>' } },
      derivatives: [{ type: 'audio/ogg; codecs="opus"', src: base + '8/84/Piano.ogg' }, { type: 'audio/mpeg', src: url }],
    }],
  };
  const original = base + 'a/ab/Ragtime.mp3';
  const second = { index: 2, pageid: 123, ns: 6, title: 'File:Ragtime.mp3', videoinfo: [{ url: original + '?utm_source=commons.wikimedia.org' }] };
  const { plugin, requests } = load('wikimedia', { query: { pages: [second, first] } });
  const [track, other] = plugin.search('piano', 2);
  assert.equal(requests[0].searchParams.get('gsrsearch'), 'intitle:"piano" filetype:audio');
  assert.equal(track.artist, 'Alice & Bob');
  assert.equal(track.duration_sec, 6);
  assert.equal(plugin.getStream(track, 'standard').url, url);
  assert.equal(plugin.getStream(other, 'standard').url, original);
  assert.equal(plugin.getStream(track, 'high'), null);
  for (const link of [url + '?token=temporary', url.replace('.org/', '.org@evil.example/'), base + '8/84/../x.mp3']) {
    track.extra.download_url = link;
    assert.equal(plugin.getStream(track, 'standard'), null);
  }
});
