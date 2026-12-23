import { episodes, webOnly, type Track } from "./types.ts";

function musicLink(text: string) {
  const netease = text.match(/^https?:\/\/(?:y\.)?music\.163\.com\/(?:#\/)?(?:m\/)?(song|playlist|album|discover\/toplist)(?:\/([1-9]\d*))?\/?(?:\?([^#\s]*))?(?:#[^\s]*)?$/i);
  if (netease && (netease[2] || /(?:^|&)id=[1-9]\d*(?:&|$)/.test(netease[3]))) {
    return { source: "netease", single: netease[1].toLowerCase() === "song" };
  }

  const qq = text.match(/^https?:\/\/(?:i\.)?y\.qq\.com\/(?:(?:n\/(?:ryqq(?:_v2)?|yqq)\/)?(song(?:Detail)?|album(?:Detail)?|playlist|toplist)(?:\/([a-z0-9]+)(?:\.html)?)?|v8\/(playsong)\.html|n2\/m\/share\/details\/(song|taoge|album)\.html)\/?(?:\?([^#\s]*))?(?:#[^\s]*)?$/i);
  if (qq) {
    const kind = qq[1] || qq[3] || qq[4];
    const single = /song/i.test(kind);
    const album = /album/i.test(kind);
    const param = single ? /(?:^|&)(?:songmid|songid|id)=[a-z0-9]+(?:&|$)/i
      : album ? /(?:^|&)(?:albummid|albumid|id)=[a-z0-9]+(?:&|$)/i
      : /(?:^|&)id=[1-9]\d*(?:&|$)/;
    if (qq[2] ? single || album || /^[1-9]\d*$/.test(qq[2]) : param.test(qq[5])) {
      return { source: "qq", single };
    }
  }
}

export function collectionSource(text: string): string | undefined {
  const link = musicLink(text);
  if (link && !link.single) return link.source;
  if (/^top:[1-9]\d*$/.test(text)) return "qq";
  if (/^chart:[a-z]{2}$/.test(text)) return "apple";
  if (/^https?:\/\/space\.bilibili\.com\/\d+\/favlist\/?\?(?:[^#\s]*&)?fid=[1-9]\d*(?:[&#][^\s]*)?$/i.test(text) ||
      /^https?:\/\/(?:www\.)?bilibili\.com\/(?:medialist\/(?:play|detail)|list)\/ml[1-9]\d*\/?(?:[?#][^\s]*)?$/i.test(text)) return "bilibili";
  if (/^https:\/\/music\.apple\.com\/[a-z]{2}\/(?:album\/(?:[^/?#\s]+\/)?[1-9]\d*|playlist\/(?:[^/?#\s]+\/)?pl\.[a-z0-9_-]+)\/?(?:[?#][^\s]*)?$/i.test(text) &&
      !/[?&]i=/.test(text)) return "apple";
  const qishui = text.match(/^https?:\/\/(?:(?:www\.)?qishui\.com|(?:(?:www|music|qishui)\.)?douyin\.com)\/(?:qishui\/)?share\/(track|playlist)\/?\?([^#\s]+)(?:#[^\s]*)?$/i);
  if (qishui) {
    const ids = qishui[2].match(/(?:^|&)(?:track|playlist)_id=[^&]*/g);
    if (ids?.length === 1 && ids[0].match(/^&?(track|playlist)_id=[1-9]\d*$/)?.[1] === qishui[1]) return "qishui";
  }
}

export function shareSource(text: string) {
  const link = musicLink(text);
  if (link?.single) return link.source;
  if (/^https?:\/\/(?:(?:www|m)\.)?bilibili\.com\/video\/(?:BV[a-z0-9]{10}|av[1-9]\d*)\/?(?:[?#][^\s]*)?$/i.test(text)) return "bilibili";
  if (/^https:\/\/(?:www\.)?jamendo\.com\/track\/[1-9]\d{0,11}(?:[/?#]|$)/i.test(text)) return "jamendo";
  if (/^https:\/\/(?:(?:(?:www|m|music)\.)?youtube\.com\/watch\?|youtu\.be\/)/i.test(text)) return "youtube";
  if (/^https:\/\/h5app\.kuwo\.cn\/m\/bodian\/playMusic\.html\?/.test(text)) return "bodian";
  if (/^https?:\/\/(?:www\.)?lizhi\.fm\/(?:voice|voicesheet)\//i.test(text)) return "lizhi";
  if (/^https?:\/\/(?:www\.)?(?:lanrentingshu\.com|lrts\.me)\/book\//i.test(text)) return "lrts";
  if (/^https:\/\/www\.jiosaavn\.com\/song\//.test(text)) return "jiosaavn";
  if (/^https:\/\/suno\.com\/(?:song|music-library)\//.test(text)) return "suno";
}

// Never send web-only items to the native queue or start a browser during autoplay.
export function playbackQueue(tracks: Track[], index = 0) {
  if (!tracks.some(webOnly)) return { queue: tracks, queueIndex: index };
  let queueIndex = index;
  const queue = tracks.filter((t, i) => {
    if (!webOnly(t)) return true;
    if (i < index) queueIndex--;
    return false;
  });
  return { queue, queueIndex };
}

export const keyOf = (track: Track) => `${track.source}:${track.id}`;
export type GroupBy = "artist" | "album";
export type Order = "default" | "title" | "artist" | "duration_sec";

export function groupTracks(tracks: Track[], by: GroupBy) {
  const groups = new Map<string, Track[]>();
  for (const t of tracks) {
    if (!t[by].trim()) continue;
    const key = by === "album" ? `${t.album}\0${t.artist}` : t.artist;
    const list = groups.get(key);
    if (list) list.push(t);
    else groups.set(key, [t]);
  }
  return [...groups.values()].sort((a, b) => b.length - a.length);
}

export function visibleTracks(tracks: Track[], query: string, order: Order) {
  const terms = query.trim().toLowerCase().split(/\s+/);
  const filtered = terms[0] ? tracks.filter(t => {
    const text = `${t.title} ${t.artist} ${t.album}`.toLowerCase();
    return terms.every(term => text.includes(term));
  }) : tracks;
  if (order === "default") return filtered;
  const result = filtered === tracks ? tracks.slice() : filtered;
  return result.sort((a, b) => order === "duration_sec" ? a.duration_sec - b.duration_sec : a[order].localeCompare(b[order], "zh-CN"));
}

// A stable permutation for a given local day; radio uses a fresh seed per batch.
function jitter(key: string, seed: number) {
  let h = seed;
  for (let i = 0; i < key.length; i++) h = Math.imul(h ^ key.charCodeAt(i), 16777619);
  h = Math.imul(h ^ (h >>> 16), 0x45d9f3b);
  return ((h ^ (h >>> 16)) >>> 0) / 2 ** 32;
}

export function mixTracks(pool: Track[], favorites: Track[], recent: Track[], follows: string[], seed: number, blocked: string[] = []) {
  const excluded = new Set(blocked);
  const artists = new Set([...follows, ...favorites.map(t => t.artist), ...recent.slice(0, 20).map(t => t.artist)]);
  const heard = new Set(recent.slice(0, 10).map(keyOf));
  const seen = new Set<string>();
  const scored = [];
  for (const t of pool) {
    if (excluded.has(t.artist) || Object.hasOwn(episodes, t.source)) continue;
    const song = t.artist ? `${t.artist}\0${t.title}`.toLowerCase() : keyOf(t);
    if (seen.has(song)) continue;
    seen.add(song);
    const score = jitter(song, seed) + (t.artist && artists.has(t.artist) ? 0.65 : 0) - (heard.has(keyOf(t)) ? 0.8 : 0);
    scored.push({ t, score });
  }
  scored.sort((a, b) => b.score - a.score);
  const picked: Track[] = [], rest: Track[] = [];
  const counts = new Map<string, number>();
  for (const { t } of scored) {
    const count = counts.get(t.artist) ?? 0;
    if (count >= 3) rest.push(t);
    else { picked.push(t); counts.set(t.artist, count + 1); }
    if (picked.length === 30) break;
  }
  return picked.concat(rest.slice(0, 30 - picked.length));
}
