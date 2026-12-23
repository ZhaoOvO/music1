import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type Setting = { Ok: boolean } | { Err: string };
interface Settings {
  auto_start: Setting;
  keep_awake: Setting;
  supported: boolean;
}

export function SystemSettings({ flash }: { flash: (text: string, error?: boolean) => void }) {
  const [settings, setSettings] = useState<Settings | null>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    function load() {
      invoke<Settings | null>("system_settings").then(value => {
        setSettings(value);
        setError("");
      }).catch(e => setError(String(e)));
    }
    load();
    window.addEventListener("focus", load);
    return () => window.removeEventListener("focus", load);
  }, []);

  if (error) return <p className="glass-desc" role="alert">{error}</p>;
  if (settings === undefined) return <p className="glass-desc" role="status">正在读取系统设置…</p>;
  if (settings === null) return null;

  const option = (key: "auto_start" | "keep_awake", label: string, description: string) => {
    const value = settings[key];
    return <label className="setting-line">
      <span>{label}<span className="view-sub">{"Err" in value ? value.Err : description}</span></span>
      <input type="checkbox" role="switch" checked={"Ok" in value && value.Ok}
        disabled={busy || !settings.supported || "Err" in value} onChange={async e => {
          const enabled = e.target.checked;
          setBusy(true);
          try {
            const saved = await invoke<boolean>(`set_${key}`, { enabled });
            setSettings(current => current && { ...current, [key]: { Ok: saved } });
            if (saved !== enabled) flash("系统设置未生效，请检查 Windows 启动应用设置。", true);
          } catch (e) { flash(String(e), true); }
          finally { setBusy(false); }
        }} />
    </label>;
  };

  return <>
    {!settings.supported && <p className="view-sub">开发版不更改 Windows 启动和电源设置。</p>}
    {option("auto_start", "登录 Windows 时自动启动 Music1", "仅对当前 Windows 用户生效。")}
    {option("keep_awake", "播放时防止电脑休眠和屏幕关闭", "暂停或停止播放后，恢复系统电源设置。")}
  </>;
}
