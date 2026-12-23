import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { RefreshCw } from "lucide-react";

interface Format {
  rate: number;
  channels: number;
  sample: string;
}

interface Choice {
  format: Format;
  buffers: number[];
}

interface OutputDevice {
  id: string;
  name: string;
  host: string;
  driver: string | null;
  isDefault: boolean;
  choices: Choice[];
}

type Preference =
  | { id: string; mode: "auto" | "compatible" }
  | { id: string; mode: "custom"; format: Format; bufferMs: number | null };

interface Outputs {
  preference: Preference;
  active: string | null;
  format: Format | null;
  bufferFrames: number | null;
  usingFallback: boolean;
  devices: OutputDevice[];
}

function sampleLabel(sample: string) {
  return `${sample.slice(1)} 位${sample[0] === "f" ? "浮点" : sample[0] === "u" ? "无符号整数" : "整数"}`;
}

function formatLabel(format: Format) {
  return `${sampleLabel(format.sample)} · ${format.rate} Hz · ${format.channels} 声道`;
}

const defaultOutput: Preference = { id: "", mode: "auto" };

export function OutputSettings({ flash }: { flash: (text: string, error?: boolean) => void }) {
  const [outputs, setOutputs] = useState<Outputs>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef(false);
  const update = useCallback(async (preference?: Preference) => {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    try {
      setOutputs(await (preference === undefined
        ? invoke<Outputs>("list_outputs")
        : invoke<Outputs>("set_output", { preference })));
      setError("");
    } catch (err) {
      if (preference === undefined) setError(String(err));
      else throw err;
    } finally { pending.current = false; setBusy(false); }
  }, []);

  useEffect(() => {
    void update();
    let timer: number | undefined;
    const refresh = () => {
      // Allow the audio worker's 1.5 s failover check to finish after hot-plug.
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void update(), 1800);
    };
    navigator.mediaDevices?.addEventListener("devicechange", refresh);
    return () => {
      window.clearTimeout(timer);
      navigator.mediaDevices?.removeEventListener("devicechange", refresh);
    };
  }, [update]);

  async function select(preference: Preference) {
    try { await update(preference); }
    catch (err) {
      flash(String(err), true);
      await update();
    }
  }

  const pref = outputs?.preference ?? defaultOutput;
  const system = outputs?.devices.find(d => d.isDefault);
  const device = pref.id ? outputs?.devices.find(d => d.id === pref.id) : system;
  const active = outputs?.devices.find(d => d.id === outputs.active);
  const choices = device?.choices ?? [];
  const mix = choices[0]?.format;
  const custom = pref.mode === "custom" ? pref : null;
  const saved = custom && choices.find(({ format, buffers }) =>
    format.sample === custom.format.sample && format.rate === custom.format.rate
    && format.channels === custom.format.channels
    && (custom.bufferMs === null || buffers.includes(custom.bufferMs)));
  const choice = saved ?? choices[0];
  const compatible = pref.mode === "compatible";
  const disabled = busy || compatible;
  const samples = [...new Set(choices.map(c => c.format.sample))];
  const rates = [...new Set(choices.map(c => c.format.rate))].sort((a, b) => a - b);
  const channels = [...new Set(choices.map(c => c.format.channels))].sort((a, b) => a - b);

  function changeFormat<K extends keyof Format>(field: K, value: Format[K]) {
    // Changing one field may require a different rate, channel count or sample type.
    const desired = { ...choice.format, [field]: value };
    const { rate, channels, sample } = desired;
    const options = choices.filter(c => c.format[field] === value);
    const target = options.find(c => c.format.rate === rate && c.format.channels === channels && c.format.sample === sample)
      ?? options.find(c => c.format.rate === rate && c.format.channels === channels)
      ?? options.find(c => c.format.rate === rate)
      ?? options[0];
    const bufferMs = saved && custom?.bufferMs && target.buffers.includes(custom.bufferMs) ? custom.bufferMs : null;
    void select({ id: pref.id, mode: "custom", format: target.format, bufferMs });
  }
  return <>
    <h2>音频设备</h2>
    <div className="form-row" aria-busy={busy}>
      <label htmlFor="audio-output">输出设备</label>
      <div className="button-row">
        <select id="audio-output" style={{ flex: 1, minWidth: 0 }} disabled={!outputs || busy}
          value={pref.id} onChange={e => void select({ id: e.target.value, mode: compatible ? "compatible" : "auto" })}>
          <option value="">跟随系统默认{system && `（${system.name}）`}</option>
          {pref.id && !device && <option value={pref.id} disabled>上次选择的设备（未连接）</option>}
          {outputs?.devices.map(d => <option key={d.id} value={d.id}>{d.name}</option>)}
        </select>
        <button type="button" className="link-btn" disabled={busy} onClick={() => void update()}><RefreshCw size={14} />刷新设备</button>
      </div>
    </div>
    {error && <p className="glass-desc" role="alert">{error}</p>}
    {device && choice && <div style={{ display: "grid", gap: 12, gridTemplateColumns: "repeat(auto-fit, minmax(145px, 1fr))" }}>
      <div className="form-row">
        <label htmlFor="audio-sample">输出格式</label>
        <select id="audio-sample" disabled={disabled || samples.length < 2} value={choice.format.sample}
          onChange={e => changeFormat("sample", e.target.value)}>
          {samples.map(s => <option key={s} value={s}>{sampleLabel(s)}</option>)}
        </select>
      </div>
      <div className="form-row">
        <label htmlFor="audio-rate">输出采样率</label>
        <select id="audio-rate" disabled={disabled || rates.length < 2} value={choice.format.rate}
          onChange={e => changeFormat("rate", Number(e.target.value))}>
          {rates.map(r => <option key={r} value={r}>{r} Hz</option>)}
        </select>
      </div>
      <div className="form-row">
        <label htmlFor="audio-channels">输出声道</label>
        <select id="audio-channels" disabled={disabled || channels.length < 2} value={choice.format.channels}
          onChange={e => changeFormat("channels", Number(e.target.value))}>
          {channels.map(n => <option key={n} value={n}>{n === 1 ? "单声道" : n === 2 ? "双声道" : `${n} 声道`}</option>)}
        </select>
      </div>
      <div className="form-row">
        <label htmlFor="audio-buffer">缓冲大小</label>
        <select id="audio-buffer" disabled={disabled || !choice.buffers.length} value={saved ? custom?.bufferMs ?? "" : ""}
          onChange={e => void select({ id: pref.id, mode: "custom", format: choice.format, bufferMs: Number(e.target.value) || null })}>
          <option value="">{pref.mode === "auto" ? "自动" : "系统默认"}</option>
          {choice.buffers.map(ms => <option key={ms} value={ms}>{ms} 毫秒</option>)}
        </select>
      </div>
    </div>}
    <div className="setting-line" role="status">
      <span>{outputs?.format ? `${active?.name ?? "当前输出"} · ${formatLabel(outputs.format)}`
        : pref.id && !device ? "所选设备未连接。"
        : choice ? `播放格式：${formatLabel(choice.format)}`
        : outputs ? "没有可用的输出设备，请连接后刷新。" : busy ? "正在获取输出设备…" : "请刷新设备列表。"}
        {outputs && <span className="view-sub">{pref.id && !device
          ? system ? "暂用系统默认设备，下次播放时重试。" : "请连接设备后刷新列表。"
          : custom && !saved && device ? "当前设备不支持上次的设置，暂用默认格式。"
          : outputs.usingFallback ? "当前正在使用备用输出，下次播放时重试。"
          : device && "更改立即生效。切换设备会重置格式和缓冲，设备断开时自动切换到系统默认设备。"}</span>}
      </span>
      {outputs?.usingFallback && device && <button type="button" className="link-btn" disabled={busy}
        onClick={() => void select(pref)}>重新连接</button>}
    </div>
    {device && mix && <details className="glass-desc">
      <summary style={{ cursor: "pointer", paddingBlock: 8 }}>设备属性</summary>
      <dl style={{ display: "grid", gridTemplateColumns: "auto 1fr", gap: "7px 20px", marginBlock: 8, overflowWrap: "anywhere" }}>
        <dt>音频接口</dt><dd>{device.host.toUpperCase()}{device.host.toLowerCase() === "wasapi" && "（共享模式）"}</dd>
        {device.driver && <><dt>驱动程序</dt><dd>{device.driver}</dd></>}
        <dt>设备默认格式</dt><dd>{formatLabel(mix)}</dd>
        <dt>可选采样率</dt><dd>{rates.join("、")} Hz</dd>
        <dt>可选输出格式</dt><dd>{samples.map(sampleLabel).join("、")}</dd>
        {outputs?.bufferFrames && outputs.active === device.id && <>
          <dt>请求缓冲</dt><dd>{outputs.bufferFrames} 帧（实际延迟由系统决定）</dd>
        </>}
      </dl>
    </details>}
    {outputs && <>
      <label className="setting-line">
        <span>兼容模式<span className="view-sub">无法播放时可尝试开启。清除自定义格式，使用设备默认格式和系统缓冲。</span></span>
        <input type="checkbox" checked={compatible} disabled={busy || !device}
          onChange={e => void select({ id: pref.id, mode: e.target.checked ? "compatible" : "auto" })} />
      </label>
      <div className="setting-line">
        <span>恢复默认<span className="view-sub">跟随系统默认设备，自动选择输出格式和缓冲大小。</span></span>
        <button type="button" className="qq-btn" disabled={busy || (!pref.id && pref.mode === "auto")}
          onClick={() => void select(defaultOutput)}>恢复默认</button>
      </div>
    </>}
  </>;
}
