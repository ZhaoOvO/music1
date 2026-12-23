import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { currentMonitor, monitorFromPoint, Window as TauriWindow } from "@tauri-apps/api/window";
import { miniBounds } from "./miniBounds";
import { miniChannel, profile } from "./preferences";
import type { PlayerStatus, Track } from "./types";
import type { Lyrics } from "./Lyrics";
import { keyOf } from "./library";

export const MINI_LABEL = "mini";
export type MiniLyrics = Pick<Lyrics, "key" | "lines">;
export type MiniRow = { key: string; title: string; artist: string; liked: boolean };
export type MiniStatus = Pick<PlayerStatus, "playing" | "loading" | "duration_sec" | "position_sec" | "volume" | "direct" | "play_mode" | "queue_index"> & {
  track: (Pick<Track, "title" | "artist" | "cover_url"> & { key: string }) | null;
  liked: boolean;
  queued: boolean;
  error?: string;
};

export function useMiniPlayer(player: PlayerStatus, pending: Track | null, lyrics: Lyrics, likes: Set<string>, error: string | undefined,
  control: (action: string, value?: number) => void, like: (track: Track) => void,
  play: (track: Track, index: number) => void, onError: (message: string) => void) {
  const [queueOpen, setQueueOpen] = useState(false);
  const [mini, setMini] = useState(false);
  const changing = useRef(false);
  const latest = useRef({ control, like, play });
  latest.current = { control, like, play };
  useEffect(() => {
    if (!miniChannel) return;
    let stale = false;
    const closed = listen("mini-closed", () => {
      stale = true;
      setMini(false);
      setQueueOpen(false);
      miniChannel?.postMessage(null);
    });
    TauriWindow.getByLabel(MINI_LABEL).then(win => win?.isVisible()).then(visible => {
      if (visible && !stale && !changing.current) setMini(true);
    }).catch(e => { if (!stale) onError(`无法读取小窗状态：${e}`); });
    return () => { stale = true; closed.then(off => off()); };
  }, []);

  // Never clone a whole queue or lyric sheet on a progress tick.
  useEffect(() => {
    if (mini) miniChannel?.postMessage({ key: lyrics.key, lines: lyrics.lines } satisfies MiniLyrics);
  }, [mini, lyrics.key, lyrics.lines]);
  useEffect(() => {
    if (!mini || !queueOpen) return;
    const queue = player.queue.map(track => {
      const key = keyOf(track);
      return { key, title: track.title, artist: track.artist, liked: likes.has(key) } satisfies MiniRow;
    });
    miniChannel?.postMessage({ queue });
  }, [mini, queueOpen, player.queue, likes]);
  useEffect(() => {
    if (!mini || !miniChannel) return;
    const { playing, duration_sec, position_sec, volume, play_mode, current_track, queue } = player;
    const song = pending ?? current_track;
    const status: MiniStatus = {
      playing, duration_sec, position_sec, volume, play_mode, error, direct: player.direct,
      loading: !!pending || player.loading, queued: !!queue.length, queue_index: player.queue_index,
      liked: !!song && likes.has(keyOf(song)),
      track: song && { key: keyOf(song), title: song.title, artist: song.artist, cover_url: song.cover_url },
    };
    const send = () => miniChannel?.postMessage(status);
    const receive = ({ data }: MessageEvent<{ action: string; value?: number; key?: string }>) => {
      const { action, value, key } = data;
      if (action === "ready") {
        send();
        miniChannel?.postMessage({ key: lyrics.key, lines: lyrics.lines } satisfies MiniLyrics);
      } else if (action === "queue") setQueueOpen(!!value);
      else if (key !== undefined) {
        const item = value === undefined ? undefined : queue[value];
        if (!item || keyOf(item) !== key || value === undefined || status.loading) return;
        if (action === "like") latest.current.like(item);
        else if (action === "remove" && value !== player.queue_index) latest.current.control("remove", value);
        else if (action === "play") {
          if (value === player.queue_index) latest.current.control("toggle");
          else latest.current.play(item, value);
        }
      } else if (action === "like") {
        if (current_track && !status.loading) latest.current.like(current_track);
      } else latest.current.control(action, value);
    };
    miniChannel.addEventListener("message", receive);
    send();
    return () => miniChannel?.removeEventListener("message", receive);
  }, [mini, player, pending, likes, error, lyrics.key, lyrics.lines]);

  async function toggle() {
    if (changing.current) return;
    changing.current = true;
    try {
      const win = await TauriWindow.getByLabel(MINI_LABEL);
      if (!win) throw new Error("未找到迷你播放器，请重启 Music1");
      if (await win.isVisible()) return await win.close();
      const { miniX: x, miniY: y } = profile.prefs.options;
      const saved = Number.isInteger(x) && Number.isInteger(y) ? await monitorFromPoint(x, y) : null;
      const monitor = saved ?? await currentMonitor();
      if (!monitor) throw new Error("无法定位当前屏幕");
      const b = miniBounds(monitor.workArea, monitor.scaleFactor, saved ? { x, y } : undefined);
      await placeMini(b);
      await win.show();
      setMini(true);
    } catch (e) { onError(`切换迷你播放器失败：${e}`); }
    finally { changing.current = false; }
  }
  return { mini, toggle };
}

export function placeMini({ x, y, width, height }: { x: number; y: number; width: number; height: number }) {
  return invoke<void>("place_mini", { x, y, width, height });
}
