import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { RefreshCw } from "lucide-react";
import { usePreference } from "./preferences";
import type { OutputFormat as Format, OutputStatus, PlayerStatus } from "./types";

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
  | { id: string; mode: "exclusive"; bitPerfect?: boolean; dsdDriver?: string | null }
  | { id: string; mode: "custom"; format: Format; bufferMs: number | null };

interface Outputs extends OutputStatus {
  preference: Preference;
  devices: OutputDevice[];
  asioDrivers: string[];
}

function sampleLabel(sample: string) {
  return `${sample.slice(1)} 位${sample[0] === "f" ? "浮点" : sample[0] === "u" ? "无符号整数" : "整数"}`;
}

function formatLabel(format: Format) {
  return `${sampleLabel(format.sample)} · ${format.rate} Hz · ${format.channels} 声道`;
}

export function outputLabel(route: OutputStatus, source: string | null, device?: string) {
  const { format, dsdDriver } = route;
  if (!format) return "";
  if (format.sample === "dsd1") {
    return `ASIO 原生 DSD · ${dsdDriver} · ${format.rate / 1_000_000} MHz · ${format.channels} 声道`;
  }
  const mode = route.bitPerfect ? "WASAPI 独占 · PCM Bit-perfect" : route.exclusive ? "WASAPI 独占" : "共享输出";
  const converted = /^(dsf|dff|dsd)$/i.test(source ?? "") ? "DSD 转 PCM · " : "";
  return `${converted}${mode} · ${device ? `${device} · ` : ""}${formatLabel(format)}`;
}

function DeviceDelay({ endpoint, name, disabled }: { endpoint: string; name: string; disabled: boolean }) {
  const [saved, save] = usePreference(`outputDelay.${endpoint}`, 0, -2000, 2000);
  const [draft, setDraft] = useState<string>();
  return <form className="form-row" style={{ marginTop: 14 }} onSubmit={e => {
    e.preventDefault();
    if (draft !== undefined && !disabled) save(Number(draft));
    setDraft(undefined);
  }}>
    <label htmlFor="device-delay" style={{ overflowWrap: "anywhere" }}>歌词延迟（毫秒） · {name}</label>
    <div className="button-row">
      <input id="device-delay" type="number" className="tabular" required min={-2000} max={2000} step={1}
        style={{ minWidth: 0, maxWidth: 120 }} aria-describedby="delay-help" disabled={disabled}
        value={draft ?? saved} onChange={e => setDraft(e.target.value)}
        onKeyDown={e => { if (e.key === "Escape") setDraft(undefined); }} />
      <button className="qq-btn" disabled={disabled || draft === undefined || Number(draft) === saved}>应用</button>
      <button type="button" className="link-btn" disabled={disabled || (!saved && draft === undefined)}
        onClick={() => { setDraft(undefined); if (saved) save(0); }}>归零</button>
    </div>
    <span id="delay-help" className="view-sub">歌词太快填正数，太慢填负数。每台设备单独记忆，范围 ±2000 毫秒，所有窗口同步生效。</span>
  </form>;
}

function gainLabel(gain: PlayerStatus["gain"]) {
  if (!gain || gain.mode === "off") return "原始响度";
  const mode = gain.mode === "estimate" ? "开头估算" : gain.mode === "track" ? "ReplayGain 单曲" : "ReplayGain 专辑";
  if (gain.missing) return `${mode} · 未读到有效标签，保留原始响度`;
  return `${mode} ${gain.db > 0 ? "+" : ""}${gain.db.toFixed(2)} dB${gain.limited ? "（已限制增益，防止削波）" : ""}`;
}

function SignalChain({ player, preset, route }: { player: PlayerStatus; preset: string; route: OutputStatus }) {
  const [fade] = usePreference("fade", 0);
  const { decoded_rate_hz: rate, channels, sample_rate_hz: sourceRate, bit_depth: depth, direct } = player;
  const out = route.format;
  if (!out || !rate || !channels) return null;
  const input = [player.format, depth && `${depth} 位`, sourceRate && `${sourceRate} Hz`, `${channels} 声道`].filter(Boolean).join(" · ");
  const conversion = [rate !== out.rate && `重采样至 ${out.rate} Hz`, channels !== out.channels && `转换为 ${out.channels} 声道`].filter(Boolean);
  return <>
    <h2>音频信号链</h2>
    <dl className="glass-desc tabular" style={{ display: "grid", gridTemplateColumns: "auto 1fr", gap: "7px 20px", margin: "10px 0 0", overflowWrap: "anywhere" }}>
      <dt>音源</dt><dd>{input}</dd>
      <dt>解码</dt><dd>{direct ? depth === 1 ? "原生 DSD" : "整数 PCM" : `${depth === 1 ? "DSD 转 " : ""}32 位浮点 PCM · ${rate} Hz`}</dd>
      <dt>处理</dt><dd>{direct ? "直通，跳过音量平衡、音效和渐入渐出" :
        [gainLabel(player.gain), preset, fade && "渐入渐出", `音量 ${Math.round(player.volume * 100)}%`].filter(Boolean).join(" · ")}</dd>
      <dt>转换</dt><dd>{conversion.join(" · ") || "原采样率、原声道"}</dd>
    </dl>
  </>;
}

const defaultOutput: Preference = { id: "", mode: "auto" };

export function OutputSettings({ flash, player, pending, preset }: {
  flash: (text: string, error?: boolean) => void;
  player: PlayerStatus;
  pending: boolean;
  preset: string;
}) {
  const [normalize, setNormalize] = usePreference("normalize", 0, 0, 3);
  const [outputs, setOutputs] = useState<Outputs>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const updating = useRef(false);
  const update = useCallback(async (preference?: Preference) => {
    if (updating.current) return;
    updating.current = true;
    setBusy(true);
    try {
      setOutputs(await (preference === undefined
        ? invoke<Outputs>("list_outputs")
        : invoke<Outputs>("set_output", { preference })));
      setError("");
    } catch (err) {
      if (preference === undefined) setError(String(err));
      else throw err;
    } finally { updating.current = false; setBusy(false); }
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
    if (preference.mode === "exclusive") {
      const target = preference.dsdDriver && preference.dsdDriver !== driver
        ? `ASIO 原生 DSD（${preference.dsdDriver}）`
        : preference.bitPerfect && (!rawPcm || pref.id !== preference.id) ? "PCM Bit-perfect" : null;
      if (target) {
        if (playing) return flash("请先暂停播放，再开启或切换直通输出。");
        if (!window.confirm(`启用 ${target}？\n\n直通时，除静音外，任何播放器音量都会以全电平输出，可能损伤听力。音效、音量平衡和渐入渐出将停用。\n\n请先调低解码器或功放的硬件音量。确认已调低并继续？`)) return;
      }
    }
    try { await update(preference); }
    catch (err) {
      flash(String(err), true);
      await update();
    }
  }

  const pref = outputs?.preference ?? defaultOutput;
  const system = outputs?.devices.find(d => d.isDefault);
  const device = pref.id ? outputs?.devices.find(d => d.id === pref.id) : system;
  const route = player.output ?? outputs;
  const active = outputs?.devices.find(d => d.id === route?.active);
  const choices = device?.choices ?? [];
  const mix = choices[0]?.format;
  const custom = pref.mode === "custom" ? pref : null;
  const saved = custom && choices.find(({ format, buffers }) =>
    format.sample === custom.format.sample && format.rate === custom.format.rate
    && format.channels === custom.format.channels
    && (custom.bufferMs === null || buffers.includes(custom.bufferMs)));
  const choice = saved ?? choices[0];
  const compatible = pref.mode === "compatible";
  const exclusive = pref.mode === "exclusive";
  const rawPcm = exclusive && !!pref.bitPerfect;
  const driver = exclusive ? pref.dsdDriver : null;
  const asio = route?.dsdDriver || (player.direct && player.bit_depth === 1 ? driver : null);
  const endpoint = asio ? `asio.${asio}` : route?.active || device?.id;
  const endpointName = asio ? `ASIO · ${asio}` : route?.active ? active?.name ?? "当前输出设备" : device?.name;
  const drivers = outputs?.asioDrivers ?? [];
  const playing = player.playing || player.loading || pending;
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
    <div className="setting-line" style={{ flexWrap: "wrap" }}>
      <label htmlFor="normalization" style={{ flex: "1 1 240px" }}>音量平衡
        <span className="view-sub" id="normalization-help">{player.direct ? "直通时不调整音量。" : "从下一首开始生效。"}
          {normalize === 1 ? "用歌曲开头的响度估算音量。" : normalize >= 2
            ? `${normalize === 3 ? "保留专辑内的音量差异。" : "按每首歌的响度调整。"}无对应标签时保留原始响度；无峰值标签时不放大。`
            : "保留歌曲的原始响度。"}</span>
      </label>
      <select id="normalization" value={normalize} aria-describedby="normalization-help"
        onChange={e => setNormalize(Number(e.target.value))}>
        <option value={0}>关闭</option>
        <option value={2}>ReplayGain 单曲</option>
        <option value={3}>ReplayGain 专辑</option>
        <option value={1}>估算响度</option>
      </select>
    </div>
    <h2>音频设备</h2>
    <div className="form-row" aria-busy={busy}>
      <label htmlFor="audio-output">输出设备</label>
      <div className="button-row">
        <select id="audio-output" style={{ flex: 1, minWidth: 0 }} disabled={!outputs || busy || (rawPcm && playing)}
          value={pref.id} onChange={e => void select(pref.mode === "custom" ? { id: e.target.value, mode: "auto" } : { ...pref, id: e.target.value })}>
          <option value="">跟随系统默认{system && `（${system.name}）`}</option>
          {pref.id && !device && <option value={pref.id} disabled>上次选择的设备（未连接）</option>}
          {outputs?.devices.map(d => <option key={d.id} value={d.id}>{d.name}</option>)}
        </select>
        <button type="button" className="link-btn" disabled={busy} onClick={() => void update()}><RefreshCw size={14} />刷新设备</button>
      </div>
    </div>
    {error && <p className="glass-desc" role="alert">{error}</p>}
    {(exclusive || device?.host.toLowerCase() === "wasapi") && <label className="setting-line">
      <span>WASAPI 独占模式<span className="view-sub">采样率自动跟随歌曲，暂停时释放设备。独占时其他应用可能无声，请先调低硬件音量。</span></span>
      <input type="checkbox" checked={exclusive} disabled={busy} aria-label="WASAPI 独占模式"
        onChange={e => void select({ id: pref.id, mode: e.target.checked ? "exclusive" : "auto" })} />
    </label>}
    {exclusive && <>
      <label className="setting-line">
        <span>PCM Bit-perfect<span className="view-sub">仅直通整数 PCM（如 FLAC、WAV、ALAC、APE）。MP3、AAC 等仍按普通独占模式播放。</span></span>
        <input type="checkbox" checked={rawPcm} disabled={busy || (playing && !rawPcm)} aria-label="PCM Bit-perfect"
          aria-describedby="direct-warning" onChange={e => void select({ ...pref, bitPerfect: e.target.checked })} />
      </label>
      <div className="form-row" style={{ marginTop: 12 }}>
        <label htmlFor="audio-dsd">原生 DSD（ASIO）</label>
        <select id="audio-dsd" value={driver ?? ""} disabled={busy || (!driver && (playing || !drivers.length))}
          aria-describedby="dsd-help direct-warning" onChange={e => void select({ ...pref, dsdDriver: e.target.value || null })}>
          <option value="">关闭原生输出（DSD 转 PCM）</option>
          {driver && !drivers.includes(driver) && <option disabled value={driver}>{driver}（未找到）</option>}
          {drivers.map(name => <option key={name} value={name} disabled={playing && name !== driver}>{name}</option>)}
        </select>
        <span className="view-sub" id="dsd-help">{!drivers.length
          ? "未检测到 ASIO 驱动。请安装解码器厂商提供的驱动后刷新设备。"
          : "选择支持原生 DSD 的解码器驱动。DSD 将通过该驱动输出，不使用 DoP。"}</span>
      </div>
      <p className="glass-desc" id="direct-warning">
        {playing && "请先暂停播放，再开启或切换直通输出。"}
        直通时以全电平输出，播放器只能静音，请用硬件调节音量。设备不支持直通时将停止播放，不自动转换。
      </p>
    </>}
    {!exclusive && device && choice && <div style={{ display: "grid", gap: 12, gridTemplateColumns: "repeat(auto-fit, minmax(145px, 1fr))" }}>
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
    {endpoint && endpointName && <DeviceDelay key={endpoint} endpoint={endpoint} name={endpointName} disabled={busy} />}
    {route && <SignalChain player={player} preset={preset} route={route} />}
    <div className="setting-line" role="status">
      <span style={{ overflowWrap: "anywhere" }}>{route?.format ? `输出：${outputLabel(route, player.format, active?.name)}`
        : pref.id && !device ? "所选设备未连接。"
        : exclusive && device ? "设备未占用，播放时自动选择输出格式。"
        : choice ? `播放格式：${formatLabel(choice.format)}`
        : outputs ? "没有可用的输出设备，请连接后刷新。" : busy ? "正在获取输出设备…" : "请刷新设备列表。"}
        {outputs && <span className="view-sub">{route?.bitPerfect || player.direct
          ? !player.volume ? "直通 · 已静音" : player.playing ? "直通 · 全电平输出" : "恢复播放时将以全电平直通输出。"
          : !route?.format && (rawPcm || driver) ? "播放时显示实际输出格式。"
          : pref.id && !device
          ? system ? "暂用系统默认设备，下次播放时重试。" : "请连接设备后刷新列表。"
          : custom && !saved && device ? "当前设备不支持上次的设置，暂用默认格式。"
          : exclusive && route?.format && !route.exclusive ? "设备正忙或不支持当前格式，已切到共享模式。下一首会重试独占。"
          : route?.usingFallback ? "当前正在使用备用输出，下次播放时重试。"
          : exclusive ? "非直通播放时，设备不支持歌曲的采样率会自动改用共享模式。"
          : device && "更改立即生效。切换设备会重置格式和缓冲，设备断开时自动切换到系统默认设备。"}</span>}
      </span>
      {route?.usingFallback && device && <button type="button" className="link-btn" disabled={busy}
        onClick={() => void select(pref)}>重新连接</button>}
    </div>
    {device && mix && <details className="glass-desc">
      <summary style={{ cursor: "pointer", paddingBlock: 8 }}>设备属性</summary>
      <dl style={{ display: "grid", gridTemplateColumns: "auto 1fr", gap: "7px 20px", marginBlock: 8, overflowWrap: "anywhere" }}>
        <dt>音频接口</dt><dd>{device.host.toUpperCase()}</dd>
        {device.driver && <><dt>驱动程序</dt><dd>{device.driver}</dd></>}
        <dt>设备默认格式</dt><dd>{formatLabel(mix)}</dd>
        <dt>共享采样率</dt><dd>{rates.join("、")} Hz</dd>
        <dt>共享输出格式</dt><dd>{samples.map(sampleLabel).join("、")}</dd>
        {route?.bufferFrames && route.active === device.id && <>
          <dt>{route.exclusive ? "设备缓冲" : "请求缓冲"}</dt><dd>{route.bufferFrames} 帧（实际延迟由系统决定）</dd>
        </>}
      </dl>
    </details>}
    {outputs && <>
      <label className="setting-line">
        <span>兼容模式<span className="view-sub">无法播放时可尝试开启。清除自定义格式，使用设备默认格式和系统缓冲。</span></span>
        <input type="checkbox" checked={compatible} disabled={busy || !device || exclusive}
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
