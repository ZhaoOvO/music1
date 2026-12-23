import assert from 'node:assert/strict';
import test from 'node:test';
import { collectionSource, groupTracks, mixTracks, playbackQueue, shareSource, visibleTracks } from './library.ts';

const song = (id, artist, title = id) => ({ id, source: 'qq', artist, title, album: '精选', duration_sec: +id });

test('only supported share paths are routed to individual sources, never to an unrelated host', () => {
  assert.equal(shareSource('https://music.youtube.com/watch?v=abcdefghijk'), 'youtube');
  assert.equal(shareSource('https://youtu.be/abcdefghijk?si=abc'), 'youtube');
  assert.equal(shareSource('https://www.lizhi.fm/voicesheet/5043906196653294145'), 'lizhi');
  assert.equal(shareSource('https://lrts.me/book/123'), 'lrts');
  assert.equal(shareSource('https://h5app.kuwo.cn/m/bodian/playMusic.html?musicId=123'), 'bodian');
  assert.equal(shareSource('https://suno.com.evil.org/song/123'), undefined);
  assert.equal(shareSource('https://www.youtube.com/playlist?list=abc'), undefined);
});

test('single tracks and collections never route to each other, even with identical IDs', () => {
  for (const [url, source] of [
    ['https://music.163.com/#/song?id=186016', 'netease'],
    ['https://y.music.163.com/m/song?userid=7&id=186016&app_version=1', 'netease'],
    ['https://y.qq.com/n/ryqq/songDetail/003abc?id=42', 'qq'],
    ['https://y.qq.com/n/yqq/song/003abc.html', 'qq'],
    ['https://i.y.qq.com/v8/playsong.html?songmid=003abc', 'qq'],
    ['https://www.bilibili.com/video/BV1xx411c7mD/?fid=42', 'bilibili'],
    ['https://m.bilibili.com/video/av42', 'bilibili'],
  ]) {
    assert.equal(shareSource(url), source, url);
    assert.equal(collectionSource(url), undefined, url);
  }
  for (const [url, source] of [
    ['https://music.163.com/#/playlist?id=186016', 'netease'],
    ['https://music.163.com/album?id=186016', 'netease'],
    ['https://music.163.com/#/discover/toplist?id=186016', 'netease'],
    ['https://y.qq.com/n/ryqq/playlist/42', 'qq'],
    ['https://i.y.qq.com/n2/m/share/details/taoge.html?x=1&id=42', 'qq'],
    ['https://y.qq.com/n/ryqq/albumDetail/003abc', 'qq'],
    ['https://space.bilibili.com/123/favlist?fid=42&ftype=create', 'bilibili'],
    ['https://www.bilibili.com/medialist/play/ml42', 'bilibili'],
    ['https://music.apple.com/cn/album/专辑名/123?l=zh', 'apple'],
    ['https://music.apple.com/us/playlist/name/pl.u-123', 'apple'],
    ['https://www.qishui.com/share/playlist?playlist_id=7036274230471712007', 'qishui'],
    ['https://music.douyin.com/share/track?track_id=42', 'qishui'],
    ['top:42', 'qq'], ['chart:cn', 'apple'],
  ]) {
    assert.equal(collectionSource(url), source, url);
    assert.equal(shareSource(url), undefined, url);
  }
  for (const url of [
    '186016', 'https://other.test/?link=https://music.163.com/playlist?id=42',
    'https://music.163.com.evil.test/song?id=42', 'https://music.163.com/artist?id=42',
    'https://music.163.com/song?id=42oops', 'https://music.163.com/#/playlist?userid=42',
    'https://y.qq.com@evil.test/n/ryqq/playlist/42', 'https://y.qq.com/n/ryqq/singer/42?id=42',
    'https://www.bilibili.com/news?fid=42', 'https://music.apple.com/cn/album/name/123?i=42',
    'https://www.qishui.com/share/playlist?track_id=42', 'https://other.test/?playlist_id=42',
    'https://www.qishui.com/share/playlist?playlist_id=42&track_id=43',
  ]) {
    assert.equal(shareSource(url), undefined, url);
    assert.equal(collectionSource(url), undefined, url);
  }
});

test('mixed playlists skip browser-only items and preserve the selected episode; radio stays music-only', () => {
  const book = { ...song('1', 'A'), source: 'lrts' };
  const blocked = { ...song('2', 'A'), source: 'itunes', extra: {web_only: '1'} };
  const episode = { ...song('3', 'A'), source: 'itunes', extra: {web_only: '0'} };
  const music = song('4', 'A');
  const list = [book, music, blocked, episode];
  assert.deepEqual(playbackQueue(list, 3), {queue: [music, episode], queueIndex: 1});
  assert.deepEqual(playbackQueue([...list, music], 4), {queue: [music, episode, music], queueIndex: 2});
  assert.deepEqual(playbackQueue([book, blocked]).queue, []);
  assert.deepEqual(mixTracks(list, [], [], [], 1), [music]);
});

test('same-name albums do not merge unrelated artists; sorting keeps the source order intact', () => {
  const tracks = [song('20', '林', 'Summer'), song('10', '林', 'Summertime'), song('1', '杨', 'Summer')];
  assert.deepEqual(groupTracks(tracks, 'album'), [tracks.slice(0, 2), [tracks[2]]]);
  assert.deepEqual(visibleTracks(tracks, '林 SUMMER', 'duration_sec'), [tracks[1], tracks[0]]);
  assert.deepEqual(visibleTracks(tracks, '', 'duration_sec').map(t => t.id), ['1', '10', '20']);
  assert.equal(tracks[0].id, '20');
});

test('mix stays stable for one seed, varies with station and keeps local versions and variety', () => {
  const local = { ...song('1', 'A'), source: 'local' };
  const tracks = [local, ...Array.from({length: 60}, (_, i) => song(String(i + 1), i < 55 ? 'A' : 'B'))];
  const mix = seed => mixTracks(tracks, [local], [], [], seed);
  assert.deepEqual(mix(1), mix(1));
  assert.notDeepEqual(mix(1), mix(2));
  assert.equal(mix(2).length, 30);
  assert.equal(mix(2).slice(0, 6).filter(t => t.artist === 'B').length, 3);
  assert.deepEqual(mixTracks(tracks.slice(0, 2), [], [], [], 42), [local]);
  assert.deepEqual(mixTracks([], [], [], [], 42), []);
  assert.deepEqual(mixTracks([local, song("2", "B")], [local], [local], ["A"], 42, ["A"]), [song("2", "B")]);
});
