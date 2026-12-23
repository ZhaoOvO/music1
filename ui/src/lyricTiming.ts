import type { LyricBundle } from "./types";

interface Word {
  text: string;
  ms: number;
  end?: number;
}

export interface LyricLine {
  ms: number;
  end?: number;
  text: string;
  translation?: string;
  romanization?: string;
  words?: Word[];
}

const stamps = /\[(\d{1,3}):([0-5]?\d)(?:[.:](\d{1,3}))?\]/g;
const inline = /<(\d{1,3}):([0-5]?\d)(?:[.:](\d{1,3}))?>|<(\d{1,10}),(\d{1,10}),\d+>/g;
const yrc = /\((\d{1,10}),(\d{1,10}),\d+\)/g;
const qrc = /\((\d{1,10}),(\d{1,10})\)/g;

function timestamp(min: string, sec: string, fraction = "") {
  return (Number(min) * 60 + Number(sec)) * 1000 + Number(fraction.padEnd(3, "0"));
}

function timedWords(row: string, format: RegExp, start: number, offset: number) {
  const words: Word[] = [];
  let index = 0, ms = start, end: number | undefined;
  for (const tag of row.matchAll(format)) {
    const text = row.slice(index, tag.index);
    index = tag.index! + tag[0].length;
    // QRC tags follow the text; YRC and both inline LRC forms precede it.
    if (format !== qrc && text) words.push({ text, ms, end });
    const next = format !== inline ? Number(tag[1]) - offset
      : tag[4] !== undefined ? start + Number(tag[4])
      : timestamp(tag[1], tag[2], tag[3]) - offset;
    const duration = format === inline ? tag[5] : tag[2];
    if (next < ms) return;
    const prev = words.at(-1);
    if (prev) prev.end = Math.min(prev.end ?? next, next);
    ms = next;
    end = duration === undefined ? undefined : ms + Number(duration);
    if (format === qrc && text) words.push({ text, ms, end });
  }
  const tail = row.slice(index);
  if (format === qrc && words.length) words[words.length - 1].text += tail;
  else if (tail) words.push({ text: tail, ms, end });
  if (words.some(w => w.text.trim() && (w.end === undefined || w.end > w.ms))) return words;
}

function parseTimed(raw: string): LyricLine[] {
  // In LRC, a positive offset advances the display, including lines before the tag.
  const offset = Number(raw.match(/\[offset:\s*([+-]?\d{1,10})\s*\]/i)?.[1] ?? 0);
  const lines = new Map<number, LyricLine>();
  for (const row of raw.split(/\r\n?|\n/)) {
    const header = row.match(/^\s*\[(\d{1,10}),(\d{1,10})\]/);
    const times = header ? [Number(header[1])] : Array.from(row.matchAll(stamps), t => timestamp(t[1], t[2], t[3]));
    if (!times.length) continue;
    const content = (header ? row.slice(header[0].length) : row.replace(stamps, "")).trim();
    const format = header && content.search(yrc) >= 0 ? yrc : header && content.search(qrc) >= 0 ? qrc : inline;
    const text = content.replace(format, "").trim();
    if (!text) continue;
    for (const time of times) {
      const ms = time - offset;
      const line: LyricLine = { ms, text };
      if (header && Number(header[2]) > 0) line.end = ms + Number(header[2]);
      if (text !== content) {
        const words = timedWords(content, format, ms, offset + times[0] - time);
        if (words) line.words = words;
      }
      const existing = lines.get(ms);
      if (!existing || (line.words && !existing.words)) {
        if (existing) line.translation = existing.translation ?? (existing.text !== text ? existing.text : undefined);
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

export type SungWord = Required<Word>;
const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });

function estimate(text: string, start: number, end: number, exact = false): SungWord[] {
  const words: SungWord[] = [];
  let latin = false, last = -1;
  for (const { segment } of graphemes.segment(text)) {
    const letter = /^[\p{Script=Latin}\p{N}]/u.test(segment);
    if (latin && (letter || /^['’\-‑]$/.test(segment))) {
      words[last].text += segment;
      continue;
    }
    latin = letter;
    if (!/^[\s\p{P}]/u.test(segment)) last = words.length;
    words.push({ text: segment, ms: 0, end: 0 });
  }
  // Estimate beats, not pixels. Punctuation lights at the break, then leaves a rest.
  let beats = 0, phrase = 0;
  for (let i = 0; i < words.length; i++) {
    const word = words[i];
    word.ms = beats;
    if (/^[\s\p{P}]/u.test(word.text)) {
      word.end = beats;
      if (phrase && i < last && !/^[\p{Ps}\p{Pi}]/u.test(word.text)) {
        if (/\s/.test(word.text)) beats += 0.12;
        else {
          beats += /[。！？.!?…]/.test(word.text) ? 1 : 0.55;
          phrase = 0;
        }
      }
      continue;
    }
    const weak = /^(的|了|着|地|得|啊|a|an|the|of|to)$/i.test(word.text);
    const syllables = word.text.match(/[aeiouy]+/gi)?.length ?? 1;
    beats += (weak ? 0.65 : phrase % 2 ? 0.88 : 1.08) + (syllables - 1) * 0.6;
    if (i === last) beats += 0.9;
    else if (/^[，。！？、,.!?…]$/.test(words[i + 1].text)) beats += 0.35;
    word.end = beats;
    phrase++;
  }
  // Don't stretch a short phrase across an instrumental break or a long outro.
  const beat = Number.isFinite(end) ? Math.min(exact ? Infinity : 560, (end - start) / (beats || 1)) : 360;
  for (const w of words) {
    w.ms = start + w.ms * beat;
    w.end = start + w.end * beat;
  }
  return words;
}

// Resolve only the active line; track length may become available after lyrics load.
export function lyricWords(line: LyricLine, next: number | undefined, duration: number): SungWord[] {
  const trackEnd = duration > 0 && duration * 1000 > line.ms ? duration * 1000 : Infinity;
  const end = Math.min(line.end ?? Infinity, next ?? Infinity, trackEnd);
  if (!line.words) return estimate(line.text, line.ms, end, line.end !== undefined);
  const words: SungWord[] = [];
  for (const w of line.words) {
    const stop = Math.min(end, w.end ?? Infinity);
    // A single tag may cover an entire phrase. Keep its anchors, estimate only within it.
    if (w.text.length > 1 && !/^[\p{Script=Latin}\p{M}\p{N}'’\-‑]+$/u.test(w.text)) {
      for (const part of estimate(w.text, w.ms, Math.max(w.ms, stop), w.end !== undefined)) words.push(part);
    } else {
      const limit = w.end ?? (w.ms + (Number.isFinite(stop) ? 3000 : 1200));
      words.push({ text: w.text, ms: w.ms, end: Math.max(w.ms, Math.min(stop, limit)) });
    }
  }
  return words;
}

function startedAt(lines: { ms: number }[], position: number) {
  let lo = 0;
  let hi = lines.length;
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    if (lines[mid].ms <= position) lo = mid + 1;
    else hi = mid;
  }
  return lo - 1;
}

export function activeLyric(lines: LyricLine[], seconds: number, advanceMs: number): number {
  return startedAt(lines, Math.round(seconds * 1000) + advanceMs);
}

// Integer part: completed words. Fraction: fill of the current word, constant during rests.
export function sungPosition(words: SungWord[], ms: number) {
  const i = startedAt(words, ms);
  if (i < 0) return 0;
  const word = words[i];
  return ms >= word.end ? i + 1 : i + (ms - word.ms) / (word.end - word.ms);
}

interface Anchor { ms: number; at: number; advancing: boolean }

export function lyricAnchor(previous: Anchor | undefined, seconds: number, advancing: boolean, at: number): Anchor {
  let ms = seconds * 1000;
  if (previous?.advancing && advancing) {
    const predicted = previous.ms + at - previous.at;
    // Smooth render-period jitter, but never ease a seek or a pause across several words.
    if (Math.abs(predicted - ms) < 40) ms += (predicted - ms) * 0.75;
  }
  return { ms, at, advancing };
}

export function lyricPosition(anchor: Anchor, now: number, advance: number) {
  // Do not keep singing through a stalled IPC call.
  return anchor.ms + advance + (anchor.advancing ? Math.min(160, Math.max(0, now - anchor.at)) : 0);
}

export function seekSeconds(line: LyricLine, advanceMs: number): number {
  return Math.max(0, (line.ms - advanceMs) / 1000);
}

export function verseRange(lines: LyricLine[], from: number, to: number, advance: number, duration: number): [number, number] {
  const last = Math.max(from, to);
  const end = lines[last].end ?? lines[last + 1]?.ms;
  return [seekSeconds(lines[Math.min(from, to)], advance), end === undefined ? duration : Math.min(duration, (end - advance) / 1000)];
}
