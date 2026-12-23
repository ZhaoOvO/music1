import type { LyricBundle } from "./types";

export interface LyricLine {
  ms: number;
  text: string;
  translation?: string;
  romanization?: string;
  words?: { text: string; ms: number; end?: number }[];
}

const inline = /<(?:(\d{1,3}):([0-5]?\d)(?:\.(\d{1,3}))?|(\d+),(\d+),\d+)>/g;

function timedWords(row: string, start: number, offset: number) {
  const words: NonNullable<LyricLine["words"]> = [];
  let index = 0, ms = start, end: number | undefined;
  for (const tag of row.matchAll(inline)) {
    if (tag.index! > index) words.push({ text: row.slice(index, tag.index), ms, end });
    const [, min, sec, fraction = "", relative, duration] = tag;
    const next = relative === undefined
      ? (Number(min) * 60 + Number(sec)) * 1000 + Number(fraction.padEnd(3, "0")) - offset
      : start + Number(relative);
    if (next < ms || !Number.isSafeInteger(next)) return;
    const prev = words.at(-1);
    if (prev) prev.end = Math.min(prev.end ?? next, next);
    ms = next;
    end = duration === undefined ? undefined : ms + Number(duration);
    index = tag.index! + tag[0].length;
  }
  if (index < row.length) words.push({ text: row.slice(index), ms, end });
  return words.length ? words : undefined;
}

function parseTimed(raw: string): LyricLine[] {
  // In LRC, a positive offset advances the display, including lines before the tag.
  const offset = Number(raw.match(/\[offset:\s*([+-]?\d+)\s*\]/i)?.[1] ?? 0);
  const stamps = /\[(\d{1,3}):([0-5]?\d)(?:[.:](\d{1,3}))?\]/g;
  const lines = new Map<number, LyricLine>();
  for (const row of raw.split(/\r\n?|\n/)) {
    const content = row.replace(stamps, "").trim();
    const text = content.replace(inline, "").trim();
    if (!text) continue;
    const times = [...row.matchAll(stamps)];
    for (const [, min, sec, fraction = ""] of times) {
      const ms = (Number(min) * 60 + Number(sec)) * 1000 + Number(fraction.padEnd(3, "0")) - offset;
      const existing = lines.get(ms);
      if (!existing) {
        const line: LyricLine = { ms, text };
        if (times.length === 1 && content !== text) line.words = timedWords(content, ms, offset);
        lines.set(ms, line);
      } else if (text !== existing.text) existing.translation ??= text;
    }
  }
  return [...lines.values()].sort((a, b) => a.ms - b.ms);
}

export function parseLyrics(bundle: LyricBundle): LyricLine[] {
  const lines = parseTimed(bundle.lrc);
  if (bundle.trans_lrc) pair(lines, parseTimed(bundle.trans_lrc), "translation");
  if (bundle.roma_lrc) pair(lines, parseTimed(bundle.roma_lrc), "romanization");
  return lines;
}

// Only pair mutual nearest neighbours: fast verses must not steal the next translation.
function pair(lines: LyricLine[], translations: LyricLine[], field: "translation" | "romanization") {
  let j = 0;
  for (let i = 0; i < lines.length && j < translations.length; i++) {
    const line = lines[i];
    while (j + 1 < translations.length &&
      Math.abs(translations[j + 1].ms - line.ms) < Math.abs(translations[j].ms - line.ms)) j++;
    const trans = translations[j];
    const distance = Math.abs(trans.ms - line.ms);
    if (distance > 750 || (lines[i + 1] && Math.abs(trans.ms - lines[i + 1].ms) < distance)) continue;
    if (trans.text !== line.text) line[field] = trans.text;
    j++;
  }
}

export function lyricRows(lines: LyricLine[], active: number, mode: number, translate: boolean) {
  const line = lines[active];
  const next = lines[active + 1]?.text;
  if (mode === 2) return { line };
  if (mode === 3) return { line, secondary: next, reverse: active % 2 === 1 };
  const translation = translate && line?.translation;
  const secondary = mode === 4 ? line?.romanization || translation : translation;
  return { line, secondary: secondary || (mode === 0 ? undefined : next) };
}

export function sungPercent(ms: number, start: number, end: number) {
  return Math.max(0, Math.min(100, (ms - start) * 100 / Math.max(1, end - start)));
}

export function activeLyric(lines: LyricLine[], seconds: number, advanceMs: number): number {
  const position = Math.round(seconds * 1000) + advanceMs;
  let lo = 0;
  let hi = lines.length;
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    if (lines[mid].ms <= position) lo = mid + 1;
    else hi = mid;
  }
  return lo - 1;
}

export function seekSeconds(line: LyricLine, advanceMs: number): number {
  return Math.max(0, (line.ms - advanceMs) / 1000);
}
