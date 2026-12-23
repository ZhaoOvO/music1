import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

interface Settings {
  mode: "auto" | "direct" | "http" | "https";
  host: string;
  port: number;
  username: string;
  has_password: boolean;
}

export function NetworkSettings({ flash }: { flash: (text: string, error?: boolean) => void }) {
  const [saved, setSaved] = useState<Settings>();
  const [draft, setDraft] = useState<Settings>();
  const [password, setPassword] = useState<string | null>(null);
  const [warning, setWarning] = useState<string | null>(null);
  const [busy, setBusy] = useState<"test" | "save">();
  const [result, setResult] = useState("");
  const [error, setError] = useState("");

  useEffect(() => {
    invoke<[Settings, string | null]>("get_network_settings").then(([settings, message]) => {
      setSaved(settings);
      setDraft(settings);
      setWarning(message);
    }).catch(e => setError(String(e)));
  }, []);

  if (!draft || !saved) return <p role={error ? "alert" : "status"} className="glass-desc">{error || "正在读取网络设置…"}</p>;
  const manual = draft.mode === "http" || draft.mode === "https";
  const unchanged = draft.mode === saved.mode && draft.host === saved.host && draft.port === saved.port && draft.username === saved.username;
  const canKeep = unchanged && saved.has_password;

  function editPassword(value: string | null) {
    setPassword(value);
    setResult("");
    setError("");
  }

  function change(values: Partial<Settings>) {
    setDraft(current => current && { ...current, ...values });
    editPassword(null);
  }

  async function submit(action: "test" | "save") {
    if (!draft || busy) return;
    setBusy(action);
    setError("");
    setResult("");
    const settings = { ...draft, host: draft.host.trim(), username: draft.username.trim(), has_password: canKeep && password === null };
    try {
      if (action === "test") {
        const ms = await invoke<number>("test_network_connection", { settings, password });
        setResult(`已连接到网易云音乐，用时 ${ms} 毫秒。`);
      } else {
        const updated = await invoke<Settings>("save_network_settings", { settings, password });
        setSaved(updated);
        setDraft(updated);
        setPassword(null);
        flash("网络设置已保存，重启 Music1 后生效");
      }
    } catch (e) { setError(String(e)); }
    finally { setBusy(undefined); }
  }

  return <div className="local-settings">
    <h2>网络设置</h2>
    <p className="glass-desc">测试使用当前填写的设置。保存后，请重启 Music1 让新设置生效。</p>
    {warning && <p className="glass-desc" role="alert">启动时未能应用代理，已暂停外部连接。{warning}</p>}
    <form aria-busy={!!busy} onSubmit={e => { e.preventDefault(); void submit("save"); }}>
      <div className="form-row">
        <label htmlFor="proxy-mode">代理类型</label>
        <select id="proxy-mode" value={draft.mode} disabled={!!busy} onChange={e => change({ mode: e.target.value as Settings["mode"] })}>
          <option value="auto">默认（自动）</option>
          <option value="direct">不使用代理</option>
          <option value="http">HTTP 代理</option>
          <option value="https">HTTPS 代理</option>
        </select>
      </div>
      {manual ? <>
        <div className="glass-grid">
          <div className="form-row">
            <label htmlFor="proxy-host">地址</label>
            <input id="proxy-host" required disabled={!!busy} placeholder="域名或 IP 地址" autoComplete="off" spellCheck={false}
              value={draft.host} onChange={e => change({ host: e.target.value })} />
          </div>
          <div className="form-row">
            <label htmlFor="proxy-port">端口</label>
            <input id="proxy-port" type="number" required min={1} max={65535} disabled={!!busy}
              value={draft.port || ""} onChange={e => change({ port: Number(e.target.value) })} />
          </div>
          <div className="form-row">
            <label htmlFor="proxy-user">用户名（可选）</label>
            <input id="proxy-user" disabled={!!busy} autoComplete="off" spellCheck={false} required={!!password}
              value={draft.username} onChange={e => change({ username: e.target.value })} />
          </div>
          <div className="form-row">
            <label htmlFor="proxy-password">密码（可选）</label>
            <div className="button-row">
              <input id="proxy-password" type="password" autoComplete="new-password" disabled={!!busy} value={password ?? ""}
                placeholder={canKeep ? password === "" ? "保存后清除" : "已保存，留空保留" : ""}
                onChange={e => editPassword(e.target.value || null)} />
              {canKeep && !password && <button type="button" className="link-btn" disabled={!!busy}
                onClick={() => editPassword(password === null ? "" : null)}>
                {password === null ? "清除密码" : "撤销清除"}
              </button>}
            </div>
          </div>
        </div>
        <p className="glass-desc">本机回环地址不经过代理。密码仅保存在 Windows 凭据管理器中。
          {saved.has_password && !unchanged && !password && "代理信息已更改，如需验证，请重新输入密码。"}
        </p>
      </> : saved.host && <p className="glass-desc">保存后将移除原有的手动代理设置和密码。</p>}
      <div className="button-row">
        <button type="button" className="qq-btn" disabled={!!busy} onClick={e => {
          if (e.currentTarget.form?.reportValidity()) void submit("test");
        }}>{busy === "test" ? "正在测试…" : "测试连接"}</button>
        <button className="qq-btn primary" disabled={!!busy || (!warning && unchanged && password === null)}>
          {busy === "save" ? "正在保存…" : "保存网络设置"}
        </button>
      </div>
      {result && <p className="glass-desc" role="status">{result}</p>}
      {error && <p className="glass-desc" role="alert">{error}</p>}
    </form>
  </div>;
}
