import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke, isTauri } from "@tauri-apps/api/core";
import "./ShortcutSettings.css";

type Flash = (text: string, error?: boolean) => void;
const labels = {
  toggle: "播放 / 暂停", prev: "上一首", next: "下一首", louder: "增大音量", quieter: "减小音量",
  main: "显示 / 隐藏主窗口", lyrics: "显示 / 隐藏桌面歌词", like: "喜欢 / 取消喜欢",
};
type Action = keyof typeof labels;
type Binding = { action: Action; chord: string; enabled: boolean; media: boolean };
type Status = { enabled: boolean; bindings: Binding[]; conflicts: { action: Action; media: boolean }[] };
type Update = { enabled?: boolean; bindings?: Binding[]; reset?: boolean };

function shortcuts(update: Update = {}) {
  return isTauri() ? invoke<Status | null>("global_shortcuts", update) : Promise.resolve(null);
}

// Windows sends registered chords to the worker instead of the focused recorder.
let recordingConflict: ((action: Action) => void) | undefined;

export function useGlobalShortcuts(flash: Flash, dispatch: (action: string) => Promise<void>) {
  const latest = useRef(dispatch);
  latest.current = dispatch;
  useEffect(() => {
    if (!isTauri()) return;
    let current = true;
    const listener = listen<Action>("global-shortcut", e => {
      if (!current) return;
      if (recordingConflict) recordingConflict(e.payload);
      else latest.current(e.payload).catch(error => flash(String(error), true));
    });
    shortcuts().then(status => {
      if (current && status?.conflicts.length) flash("部分快捷键未生效，请在设置中查看冲突", true);
    }).catch(e => { if (current) flash(String(e), true); });
    return () => { current = false; listener.then(off => off()); };
  }, []);
}

export function useWindowKeydown(handle: (event: globalThis.KeyboardEvent) => void) {
  const latest = useRef(handle);
  latest.current = handle;
  useEffect(() => {
    const keydown = (event: globalThis.KeyboardEvent) => latest.current(event);
    window.addEventListener("keydown", keydown);
    return () => window.removeEventListener("keydown", keydown);
  }, []);
}

const localKeys = [
  ["播放 / 暂停", "空格"],
  ["上一首 / 下一首", "Ctrl + ← / →"],
  ["快退 / 快进 5 秒", "Ctrl + Shift + ← / →"],
  ["增大 / 减小音量", "Ctrl + ↑ / ↓"],
  ["喜欢 / 取消喜欢", "Ctrl + D"],
  ["显示 / 隐藏歌词页", "Ctrl + L"],
  ["锁定 / 解锁桌面歌词", "Ctrl + Alt + L"],
  ["切换小窗", "Ctrl + M"],
  ["定位到搜索框", "Ctrl + K"],
  ["收起搜索建议、播放队列或歌词页", "Esc"],
];

const keyNames: Record<string, string> = { Left: "←", Right: "→", Up: "↑", Down: "↓", Space: "空格" };

export function ShortcutSettings({ flash }: { flash: Flash }) {
  const [status, setStatus] = useState<Status | null>();
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState("");
  const [recording, setRecording] = useState<Action>();

  async function apply(update?: Update) {
    setBusy(true);
    setRecording(undefined);
    try {
      setStatus(await shortcuts(update));
      setError("");
    } catch (e) {
      setError(String(e));
      flash(String(e), true);
    } finally { setBusy(false); }
  }

  useEffect(() => { void apply(); }, []);
  useEffect(() => {
    if (!recording) return;
    recordingConflict = action => {
      flash(`此键已用于「${labels[action]}」，请换一个组合键`, true);
    };
    return () => { recordingConflict = undefined; };
  }, [recording, flash]);

  function change(binding: Binding, patch: Partial<Binding>) {
    if (status) void apply({ bindings: status.bindings.map(b => b === binding ? { ...b, ...patch } : b) });
  }

  function record(e: KeyboardEvent<HTMLButtonElement>, binding: Binding) {
    if (recording !== binding.action || e.key === "Tab") return;
    e.stopPropagation();
    e.preventDefault();
    if (e.key === "Escape") { setRecording(undefined); return; }
    if (e.repeat || e.nativeEvent.isComposing || ["Alt", "Control", "Shift", "Meta"].includes(e.key)) return;
    if (e.metaKey || !/^(Key[A-Z]|Digit[0-9]|Arrow(Left|Right|Up|Down)|Space|F([1-9]|1[01]))$/.test(e.code)) {
      flash("主键支持字母、数字、方向键、空格或 F1 至 F11", true);
      return;
    }
    const modifiers = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift"].filter(Boolean);
    if (modifiers.length < 2) { flash("请同时按下 Ctrl、Alt、Shift 中的至少两个键", true); return; }
    const key = e.code.replace(/^(Key|Digit|Arrow)/, "");
    change(binding, { chord: [...modifiers, key].join("+") });
  }

  function conflict(binding: Binding, media: boolean) {
    if (status?.conflicts.some(c => c.action === binding.action && c.media === media)) {
      return <span className="view-sub shortcut-conflict">未生效，可能已被占用</span>;
    }
  }

  return <div className="local-settings shortcuts">
    <div className="section-title-row">
      <h2>全局快捷键</h2>
      {status && <button type="button" className="link-btn" disabled={busy}
        onClick={() => void apply({ reset: true })}>恢复默认组合键</button>}
    </div>
    {status === null ? <p className="glass-desc">全局快捷键仅适用于 Windows 桌面版。</p> : <>
      <label className="setting-line">
        <span>启用全局快捷键<span className="view-sub">在其他应用中也能控制 Music1。关闭时仍可编辑，开启后生效。</span></span>
        <input type="checkbox" role="switch" checked={status?.enabled ?? false} disabled={busy || !status}
          onChange={e => void apply({ enabled: e.target.checked })} />
      </label>
      {(error || !!status?.conflicts.length) && <div className="setting-line" role="alert">
        <span>{error || "部分快捷键未生效，请更换组合键或关闭占用它们的应用后重试。"}</span>
        <button type="button" className="link-btn" disabled={busy} onClick={() => void apply()}>重新加载</button>
      </div>}
      {status && <>
        <p className="glass-desc">点击组合键后，按住 Ctrl、Alt、Shift 中的至少两个键，再按主键。按 Esc 取消。</p>
        {status.bindings.map(b => {
          const active = recording === b.action;
          const label = labels[b.action];
          const chord = b.chord.split("+").map(key => keyNames[key] ?? key).join(" + ");
          return <div className="setting-line shortcut-row" key={b.action}>
            <span>{label}{conflict(b, false)}</span>
            <button type="button" className="qq-btn" disabled={busy} aria-pressed={active}
              aria-label={`录制${label}快捷键，当前为 ${chord}`}
              onClick={() => setRecording(active ? undefined : b.action)}
              onBlur={() => setRecording(undefined)} onKeyDown={e => record(e, b)}>
              {active ? "请按组合键…" : chord}
            </button>
            <input type="checkbox" role="switch" aria-label={`启用${label}组合键`} disabled={busy}
              checked={b.enabled} onChange={e => change(b, { enabled: e.target.checked })} />
          </div>;
        })}
        <h2>多媒体键</h2>
        <p className="glass-desc">独立于全局快捷键。开启后，键盘上的对应媒体键将控制 Music1。</p>
        {status.bindings.filter(b => ["toggle", "prev", "next"].includes(b.action)).map(b =>
          <label className="setting-line" key={b.action}>
            <span>{labels[b.action]}{conflict(b, true)}</span>
            <input type="checkbox" role="switch" disabled={busy} checked={b.media}
              onChange={e => change(b, { media: e.target.checked })} />
          </label>)}
      </>}
    </>}
    <h2>主窗口快捷键</h2>
    {localKeys.map(([label, key]) => <div className="setting-line" key={label}><span>{label}</span><kbd>{key}</kbd></div>)}
  </div>;
}
