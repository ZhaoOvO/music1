import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { currentMonitor, monitorFromPoint, Window as TauriWindow } from "@tauri-apps/api/window";
import { miniBounds } from "./miniBounds";
import { miniChannel, profile } from "./preferences";
import type { PlayerStatus, Track } from "./types";

export const MINI_LABEL = "mini";
export type MiniStatus = Pick<PlayerStatus, "playing" | "loading" | "duration_sec" | "position_sec" | "volume" | "play_mode"> & {
  track: Pick<Track, "title" | "artist" | "cover_url"> | null;
  liked: boolean;
  queued: boolean;
  error?: string;
};

export function useMiniPlayer(player: PlayerStatus, pending: Track | null, liked: boolean, error: string | undefined,
  control: (action: string, value?: number) => void, like: () => void, onError: (message: string) => void) {
  const [mini, setMini] = useState(false);
  const changing = useRef(false);
  const latest = useRef({ control, like });
  latest.current = { control, like };
  useEffect(() => {
    if (!miniChannel) return;
    let stale = false;
    const closed = listen("mini-closed", () => {
      stale = true;
      setMini(false);
      miniChannel?.postMessage(null);
    });
    TauriWindow.getByLabel(MINI_LABEL).then(win => win?.isVisible()).then(visible => {
      if (visible && !stale && !changing.current) setMini(true);
    }).catch(e => { if (!stale) onError(`无法读取小窗状态：${e}`); });
    return () => { stale = true; closed.then(off => off()); };
  }, []);

  // Forward only the display fields, not the queue or a second stream of native status requests.
  useEffect(() => {
    if (!mini || !miniChannel) return;
    const { playing, duration_sec, position_sec, volume, play_mode, current_track, queue } = player;
    const song = pending ?? current_track;
    const status: MiniStatus = {
      playing, duration_sec, position_sec, volume, play_mode, liked, error,
      loading: !!pending || player.loading, queued: !!queue.length,
      track: song && { title: song.title, artist: song.artist, cover_url: song.cover_url },
    };
    const send = () => miniChannel?.postMessage(status);
    const receive = ({ data }: MessageEvent<{ action: string; value?: number }>) => {
      if (data.action === "ready") send();
      else if (data.action === "like") latest.current.like();
      else latest.current.control(data.action, data.value);
    };
    miniChannel.addEventListener("message", receive);
    send();
    return () => miniChannel?.removeEventListener("message", receive);
  }, [mini, player, pending, liked, error]);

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
