import { useSyncExternalStore } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, isTauri } from "./api";
import type { LibraryHistory, Track } from "./types";

export const profile = {
  dir: "~/.music1",
  prefs: { preset: "original", speed: 1, options: {} as Record<string, number> },
  history: { searches: [], recent: [], following: [], blocked: [] } as LibraryHistory,
};

function legacyList(key: string): unknown[] {
  const raw = localStorage.getItem(key);
  if (!raw) return [];
  try {
    const list = JSON.parse(raw);
    return Array.isArray(list) ? list : [];
  } catch { return []; }
}

function legacyProfile() {
  const names = (key: string) => legacyList(key).filter((s): s is string => typeof s === "string" && !!s.trim());
  const recent = legacyList("music1-recent").filter((item): item is Track => {
    const t = item as Track;
    return t && [t.id, t.source, t.title, t.artist, t.album].every(s => typeof s === "string") && Number.isInteger(t.duration_sec);
  });
  const lyrics: Record<string, number> = {};
  for (const key of Object.keys(localStorage)) {
    if (!key.startsWith("lyrics.")) continue;
    const n = Number(localStorage.getItem(key));
    if (Number.isInteger(n) && Math.abs(n) <= 1_000_000) lyrics[key] = n;
  }
  return { legacy: { recent, searches: names("music1-searches"), following: names("music1-following"), blocked: [] }, lyrics };
}

const listeners = new Set<() => void>();
function subscribe(notify: () => void) {
  listeners.add(notify);
  return () => { listeners.delete(notify); };
}
function update(key: string, value: number | null) {
  if (value === null) delete profile.prefs.options[key];
  else profile.prefs.options[key] = value;
  listeners.forEach(notify => notify());
}

// WebView2 shares an origin across running copies of Music1.
export let miniChannel: BroadcastChannel | null = null;
export let lyricChannel: BroadcastChannel | null = null;
 
export async function initProfile(desktop: boolean) {
  if (!isTauri()) return;
  const unlisten = await listen<[string, number | null]>("preference-changed", e => update(...e.payload));
  try {
    let data = await api.loadProfile(null, {});
    if (!desktop && !data.history) {
      const { legacy, lyrics } = legacyProfile();
      data = await api.loadProfile(legacy, lyrics);
    }
    miniChannel = new BroadcastChannel(`mini:${data.pid}`);
    lyricChannel = new BroadcastChannel(`desktop-lyrics:${data.pid}`);
    profile.dir = data.dir;
    profile.prefs = data.prefs;
    if (data.history) profile.history = data.history;
  } catch (e) {
    unlisten();
    throw e;
  }
}

export function usePreference(key: string, initial: number, min = 0, max = 1) {
  const value = useSyncExternalStore(subscribe, () => profile.prefs.options[key]);
  const set = (next: number) => {
    if (!isTauri()) return update(key, next);
    api.setPreference(key, next).catch(e => window.dispatchEvent(new CustomEvent("preference-error", { detail: String(e) })));
  };
  return [Number.isInteger(value) && value >= min && value <= max ? value : initial, set] as const;
}
