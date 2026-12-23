import React from "react";
import ReactDOM from "react-dom/client";
import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import "./styles.css";
import { App } from "./App";
import { LockOpen, Volume2, VolumeX } from "lucide-react";
import { listen } from "@tauri-apps/api/event";
import { installEditMenu } from "./ContextMenu";
import { api } from "./api";
import { initProfile } from "./preferences";
import { DESKTOP_LABEL, DesktopLyrics } from "./Lyrics";

import { MINI_LABEL } from "./useMiniPlayer";
import { MiniPlayer } from "./MiniPlayer";
import { Theme } from "./Theme";

const label = isTauri() ? getCurrentWindow().label : "main";
const desktop = label === DESKTOP_LABEL;
const mini = label === MINI_LABEL;
const unlock = label === "lyric-unlock";
const volume = label === "volume";
if (desktop || mini || unlock || volume) document.documentElement.classList.add(mini || volume ? "mini-window" : "lyrics-window");
installEditMenu();

const root = ReactDOM.createRoot(document.getElementById("root")!);
async function start() {
  try {
    if (unlock) {
      root.render(<button className="lyric-unlock" aria-label="解锁桌面歌词" onClick={() =>
        api.setPreference("lyrics.locked", 0).catch(e => window.alert(`解锁失败：${e}`))}><LockOpen size={15} />解锁</button>);
      return;
    }
    if (volume) {
      await initProfile(true);
      await listen<number>("volume-level", ({ payload }) => {
        const Icon = payload ? Volume2 : VolumeX;
        root.render(<><Theme /><output className="volume-feedback tabular" aria-label="音量">
          <Icon size={19} /><span><i style={{ width: `${payload / 1.2}%` }} /></span>{payload}%
        </output></>);
      });
      return;
    }
    await initProfile(desktop || mini);
    root.render(<React.StrictMode><Theme />{desktop ? <DesktopLyrics /> : mini ? <MiniPlayer /> : <App />}</React.StrictMode>);
  } catch (e) {
    root.render(<div className="empty-placeholder" role="alert">
      读取本机资料失败：{String(e)}
      <button className="qq-btn" onClick={start}>重新读取</button>
    </div>);
  }
}
start();
