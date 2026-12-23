import { parseLyrics, type LyricLine } from "./lyricTiming.ts";
import type { LyricBundle, Track } from "./types";

export type Version = Pick<Track, "title" | "artist" | "album" | "duration_sec"> & { lyrics: LyricBundle };

export interface Candidate extends Version {
  lines: LyricLine[];
  source: string;
  detail: string;
}

export function previews(source: string, versions: Version[]): Candidate[] {
  return versions.flatMap(version => {
    const lines = parseLyrics(version.lyrics);
    if (!lines.length) return [];
    const detail = [lines.some(line => line.words) ? "逐字" : "逐行"];
    if (lines.some(line => line.translation)) detail.push("译文");
    if (lines.some(line => line.romanization)) detail.push("罗马音");
    return [{ ...version, lines, source, detail: detail.join(" · ") }];
  });
}

// Timed credits frequently precede the first sung line. Prefer the actual first
// word of a phrase when the line timestamp includes a lead-in.
export function vocalAnchors(lines: LyricLine[]) {
  const times: number[] = [];
  for (const line of lines) {
    if (!/\p{L}/u.test(line.text) || /^(?:词|曲|原唱|演唱|作[词曲]|编曲|制作人?|录音|混音|翻译|歌手|专辑|lyrics?|music|written by|composer|arranger|vocals?)\s*[:：/]/i.test(line.text)) continue;
    const ms = line.words?.find(w => /\p{L}/u.test(w.text))?.ms ?? line.ms;
    if (ms >= 0 && ms <= 600000 && ms - (times.at(-1) ?? -1600) >= 1600) times.push(ms);
    if (times.length === 18) break;
  }
  return times;
}
