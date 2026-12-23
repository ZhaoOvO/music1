use super::{effects, progressive, AudioEngine, AudioError, AudioRequest, Result, SharedState, Sink, SourceData, Storage};
use music_model::{OutputFormat as Format, OutputStatus};
use rodio::cpal::{
    self,
    traits::{DeviceTrait, HostTrait},
    BufferSize, DeviceId, ErrorKind, SupportedBufferSize, SupportedStreamConfig,
};
use rodio::{mixer::Mixer, ChannelCount, DeviceSinkBuilder, MixerDeviceSink, SampleRate, Source};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const KEY: &str = "output_device";

#[derive(Default)]
pub(super) struct LyricDelays {
    pcm: std::collections::HashMap<String, i32>,
    asio: std::collections::HashMap<String, i32>,
}

impl SharedState {
    pub(super) fn lyric_delay(&self) -> f64 {
        let route = &self.status.output;
        let ms = match &route.dsd_driver {
            Some(driver) => self.lyric_delays.asio.get(driver),
            None => route.active.as_ref().and_then(|id| self.lyric_delays.pcm.get(id)),
        };
        f64::from(ms.copied().unwrap_or_default()) / 1000.0
    }
}

const BUFFER_MS: [u32; 8] = [10, 20, 30, 50, 100, 200, 500, 1000];

#[derive(Clone, Copy)]
pub(super) struct Signal {
    pub rate: SampleRate,
    pub channels: ChannelCount,
}

fn shared_format(config: SupportedStreamConfig) -> Format {
    Format {
        rate: config.sample_rate(),
        channels: config.channels(),
        sample: config.sample_format().to_string(),
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
enum Mode {
    #[default]
    Auto,
    Compatible,
    Exclusive,
    Custom {
        format: Format,
        #[serde(rename = "bufferMs")]
        buffer_ms: Option<u32>,
    },
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct DirectOptions {
    pub bit_perfect: bool,
    pub dsd_driver: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
pub struct OutputPreference {
    id: String,
    #[serde(flatten)]
    mode: Mode,
    #[serde(flatten)]
    direct: DirectOptions,
}

#[derive(Serialize)]
struct Choice {
    format: Format,
    buffers: Vec<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDevice {
    id: String,
    name: String,
    host: String,
    driver: Option<String>,
    is_default: bool,
    // The first entry is always the device's mix format.
    choices: Vec<Choice>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputSelection {
    preference: OutputPreference,
    asio_drivers: Vec<String>,
    #[serde(flatten)]
    current: OutputStatus,
}

fn buffer_frames(config: &SupportedStreamConfig, ms: u32) -> Option<u32> {
    if !BUFFER_MS.contains(&ms) {
        return None;
    }
    let frames = ((u64::from(config.sample_rate()) * u64::from(ms) + 500) / 1000) as u32;
    let allowed = match *config.buffer_size() {
        // CPAL reports the fixed WASAPI callback period, not a maximum ring-buffer duration.
        #[cfg(windows)]
        SupportedBufferSize::Range { min, max } if min == max => frames >= min,
        SupportedBufferSize::Range { min, max } => (min..=max).contains(&frames),
        SupportedBufferSize::Unknown => cfg!(windows),
    };
    (allowed && frames > 0).then_some(frames)
}

fn configs(
    device: &cpal::Device,
    default: SupportedStreamConfig,
) -> impl Iterator<Item = SupportedStreamConfig> {
    let ranges = device.supported_output_configs().into_iter().flatten();
    std::iter::once(default).chain(ranges.flat_map(move |range| {
        let min = range.min_sample_rate();
        let max = range.max_sample_rate();
        let common = [8000, 16000, 22050, 32000, 44100, 48000, 88200, 96000, 176400, 192000, 384000];
        std::iter::once(min)
            .chain(common.into_iter().filter(move |&r| min < r && r < max))
            .chain((min != max).then_some(max))
            .filter_map(move |rate| range.try_with_sample_rate(rate))
            .filter(move |cfg| !cfg.sample_format().is_dsd() && *cfg != default)
    }))
}

fn custom_config(
    configs: impl Iterator<Item = SupportedStreamConfig>,
    format: &Format,
    buffer_ms: Option<u32>,
) -> Result<(SupportedStreamConfig, BufferSize)> {
    configs
        .filter(|cfg| cfg.sample_rate() == format.rate && cfg.channels() == format.channels)
        .find_map(|cfg| {
            if cfg.sample_format().to_string() != format.sample {
                return None;
            }
            let buffer = match buffer_ms {
                Some(ms) => BufferSize::Fixed(buffer_frames(&cfg, ms)?),
                None => BufferSize::Default,
            };
            Some((cfg, buffer))
        })
        .ok_or_else(|| AudioError::Rejected("设备不支持此输出格式或缓冲大小，请刷新设备列表".into()))
}

impl AudioEngine {
    pub fn set_lyric_delay(&self, endpoint: &str, ms: i32) {
        let mut st = self.state.lock().unwrap();
        let (map, id) = match endpoint.strip_prefix("asio.") {
            Some(driver) => (&mut st.lyric_delays.asio, driver),
            None => (&mut st.lyric_delays.pcm, endpoint),
        };
        if ms == 0 || !(-2000..=2000).contains(&ms) {
            map.remove(id);
        } else if map.get(id) != Some(&ms) {
            map.insert(id.to_owned(), ms);
        }
    }

    pub fn output_devices() -> Result<Vec<OutputDevice>> {
        let host = cpal::default_host();
        let default = default_id();
        let devices = host
            .output_devices()
            .map_err(|e| AudioError::Device(format!("无法获取输出设备：{e}")))?;
        Ok(devices
            .filter_map(|device| {
                let id = device.id().ok()?;
                let config = device.default_output_config().ok()?;
                let desc = device.description().ok()?;
                let choices = configs(&device, config)
                    .map(|cfg| Choice {
                        format: shared_format(cfg),
                        buffers: BUFFER_MS
                            .into_iter()
                            .filter(|&ms| buffer_frames(&cfg, ms).is_some())
                            .collect(),
                    })
                    .collect();
                Some(OutputDevice {
                    id: id.to_string(),
                    name: desc.name().to_owned(),
                    host: id.host().to_string(),
                    driver: desc.driver().map(str::to_owned),
                    is_default: default.as_ref() == Some(&id),
                    choices,
                })
            })
            .collect())
    }

    /// None reads the current route; an empty ID selects the system default.
    pub fn output_selection(&self, select: Option<OutputPreference>) -> Result<OutputSelection> {
        let (reply, result) = mpsc::sync_channel(0);
        self.tx
            .send(AudioRequest::Output { select, reply })
            .map_err(|_| AudioError::Device("音频线程已退出".into()))?;
        result
            .recv()
            .map_err(|_| AudioError::Device("音频线程已退出".into()))?
    }
}

fn default_id() -> Option<DeviceId> {
    cpal::default_host().default_output_device()?.id().ok()
}

enum Stream {
    Shared(MixerDeviceSink),
    #[cfg(windows)]
    Exclusive(super::exclusive::Stream),
    #[cfg(windows)]
    Direct(super::direct::Stream),
}

pub(super) struct Device {
    stream: Stream,
    id: Option<DeviceId>,
    lost: Arc<AtomicBool>,
    alternate_for: Option<DeviceId>,
    custom: bool,
}

impl Device {
    pub fn mixer(&self) -> &Mixer {
        match &self.stream {
            Stream::Shared(stream) => stream.mixer(),
            #[cfg(windows)]
            Stream::Exclusive(stream) => &stream.mixer,
            #[cfg(windows)]
            Stream::Direct(_) => unreachable!("a direct stream never has a mixer"),
        }
    }

    fn exclusive(&self) -> bool {
        !matches!(self.stream, Stream::Shared(_))
    }

    fn matches_signal(&self, signal: Signal) -> bool {
        match &self.stream {
            Stream::Shared(_) => true,
            #[cfg(windows)]
            Stream::Direct(_) => false,
            #[cfg(windows)]
            Stream::Exclusive(stream) => {
                stream.format.rate == signal.rate.get() && stream.format.channels == signal.channels.get()
            }
        }
    }

    fn open(preferred: Option<&DeviceId>, mode: &Mode, signal: Option<Signal>) -> Result<Self> {
        let host = cpal::default_host();
        let device = match preferred {
            Some(id) => host.device_by_id(id).filter(DeviceTrait::supports_output),
            None => host.default_output_device(),
        };
        let result = device
            .ok_or_else(|| AudioError::Device("输出设备未连接，请刷新设备列表".into()))
            .and_then(|device| Self::connect(device, mode, signal));
        if preferred.is_some() || matches!(mode, Mode::Custom { .. } | Mode::Exclusive) {
            return result;
        }
        result.or_else(|error| {
            // Keep the callback and the real endpoint even on a last-resort sink.
            let default = default_id();
            let mut next = host
                .output_devices()
                .into_iter()
                .flatten()
                .filter(|d| d.description().is_ok_and(|desc| desc.driver() != Some("null")))
                .find_map(|d| Self::connect(d, mode, None).ok())
                .ok_or(error)?;
            next.alternate_for = default;
            Ok(next)
        })
    }

    fn connect(device: cpal::Device, mode: &Mode, signal: Option<Signal>) -> Result<Self> {
        let id = device.id().ok();
        let lost = Arc::new(AtomicBool::new(false));
        // Resolve the exact CPAL endpoint first: an absent saved ID must not
        // silently take exclusive ownership of a different device.
        #[cfg(windows)]
        if let (Mode::Exclusive, Some(signal), Some(endpoint)) = (mode, signal, id.as_ref()) {
            if let Some(stream) = super::exclusive::Stream::open(endpoint, signal, lost.clone()) {
                return Ok(Self {
                    stream: Stream::Exclusive(stream), id, lost, alternate_for: None, custom: false,
                });
            }
        }
        let builder = match mode {
            Mode::Custom { format, buffer_ms } => {
                let default = device.default_output_config()
                    .map_err(|e| AudioError::Device(format!("无法读取设备格式：{e}")))?;
                let (config, buffer) = custom_config(configs(&device, default), format, *buffer_ms)?;
                DeviceSinkBuilder::default()
                    .with_device(device)
                    .with_supported_config(&config)
                    .with_buffer_size(buffer)
            }
            Mode::Auto | Mode::Compatible | Mode::Exclusive => {
                let builder = DeviceSinkBuilder::from_device(device)
                    .map_err(|e| AudioError::Device(format!("无法读取设备格式：{e}")))?;
                if matches!(mode, Mode::Compatible) {
                    builder.with_buffer_size(BufferSize::Default)
                } else {
                    builder
                }
            }
        };
        let signal = lost.clone();
        let builder = builder.with_error_callback(move |err| match err.kind() {
            ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
            _ => signal.store(true, Relaxed),
        });
        let custom = matches!(mode, Mode::Custom { .. });
        let stream = if matches!(mode, Mode::Exclusive) {
            // If even the mix format is unavailable, don't redirect private audio to speakers.
            builder.open_stream().map_err(|e| AudioError::Device(format!(
                "设备被占用或不可用，请关闭占用设备的程序或更换输出设备：{e}"
            )))?
        } else {
            let result = if custom { builder.open_stream() } else { builder.open_sink_or_fallback() };
            result.map_err(|e| AudioError::Device(format!("无法打开输出设备：{e}")))?
        };
        Ok(Self { stream: Stream::Shared(stream), id, lost, alternate_for: None, custom })
    }

    #[cfg(windows)]
    fn direct(preferred: Option<&DeviceId>, options: &DirectOptions, track: Arc<super::direct::Track>) -> Result<Self> {
        let id = preferred.cloned().or_else(default_id);
        if track.spec.format != karbon_audio::decoder::SampleFormat::Dsd
            && id.as_ref().and_then(|id| cpal::default_host().device_by_id(id)).is_none()
        {
            return Err(AudioError::Device("Bit-perfect 输出设备未连接，请重新选择设备".into()));
        }
        let stream = super::direct::Stream::open(track, id.clone(), options.dsd_driver.clone())?;
        Ok(Self {
            stream: Stream::Direct(stream), id, lost: Arc::new(AtomicBool::new(false)),
            alternate_for: None, custom: false,
        })
    }

    fn disconnected(&self) -> bool {
        self.lost.load(Relaxed)
    }
}

pub(super) struct Route {
    storage: Arc<Storage>,
    preferred: Option<DeviceId>,
    mode: Mode,
    direct: DirectOptions,
    pub active: Option<Device>,
    last_position: Option<Duration>,
}

impl Route {
    pub fn new(storage: Arc<Storage>) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Current(OutputPreference),
            Legacy(String),
        }
        let pref = match storage.setting::<Saved>(KEY) {
            Ok(Some(Saved::Current(pref))) => pref,
            Ok(Some(Saved::Legacy(id))) => OutputPreference { id, ..Default::default() },
            Ok(None) | Err(music_storage::StorageError::Json(_)) => OutputPreference::default(),
            Err(error) => return Err(error.into()),
        };
        let preferred = pref.id.parse().ok();
        let valid = pref.id.is_empty() || preferred.is_some();
        let direct = if valid && cfg!(windows) && matches!(pref.mode, Mode::Exclusive) {
            pref.direct
        } else {
            DirectOptions::default()
        };
        Ok(Self {
            storage,
            preferred,
            mode: if valid { pref.mode } else { Mode::Auto },
            direct,
            active: None,
            last_position: None,
        })
    }

    pub fn options(&self) -> DirectOptions {
        self.direct.clone()
    }

    pub fn attach(
        &mut self,
        playback: &progressive::Playback,
        decoder: SourceData,
        gain: f32,
        duration: f64,
        effects: Arc<effects::Controls>,
    ) -> Result<(Sink, Option<Device>)> {
        match decoder {
            SourceData::Mixed(pcm) => {
                let next = self.prepare_playback(playback.signal())?;
                let device = next.as_ref().or(self.active.as_ref()).unwrap();
                let player = effects.player(device.mixer(), pcm.amplify(gain), duration, playback.clock.clone());
                Ok((Sink::Mixed(player), next))
            }
            #[cfg(windows)]
            SourceData::Direct(track) => {
                self.release();
                let next = Device::direct(self.preferred.as_ref(), &self.direct, track.clone())?;
                Ok((Sink::Direct(track), Some(next)))
            }
        }
    }

    pub fn release(&mut self) {
        #[cfg(windows)]
        let relock = self.active.as_ref().and_then(|device| match &device.stream {
            Stream::Direct(stream) if stream.status.dsd_driver.is_some() => device.id.clone(),
            _ => None,
        });
        self.active = None;
        self.last_position = None;
        // USB DACs can withdraw their Windows PCM endpoint while ASIO owns the DSD clock.
        #[cfg(windows)]
        if let Some(id) = relock {
            let host = cpal::default_host();
            let deadline = std::time::Instant::now() + Duration::from_millis(1500);
            while host.device_by_id(&id).is_none() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }

    // Retry an unavailable format once per track, not on every device check.
    pub fn prepare_playback(&mut self, signal: Signal) -> Result<Option<Device>> {
        if let Some(active) = self.active.as_ref().filter(|d| !d.disconnected()) {
            if !self.using_fallback(active) && active.matches_signal(signal) {
                return Ok(None);
            }
            if !matches!(self.mode, Mode::Exclusive) {
                return Ok(Device::open(self.preferred.as_ref(), &self.mode, Some(signal)).ok());
            }
        }
        self.release();
        self.prepare_recovery(signal).map(Some)
    }

    fn using_fallback(&self, active: &Device) -> bool {
        self.preferred.as_ref().is_some_and(|id| Some(id) != active.id.as_ref())
            || (matches!(self.mode, Mode::Custom { .. }) && !active.custom)
            || (matches!(self.mode, Mode::Exclusive) && !active.exclusive())
            || active.alternate_for.is_some()
    }

    pub fn current(&self) -> OutputStatus {
        let Some(device) = self.active.as_ref().filter(|d| !d.disconnected()) else {
            return OutputStatus::default();
        };
        let (format, buffer_frames) = match &device.stream {
            Stream::Shared(stream) => {
                let cfg = stream.config();
                let frames = match cfg.buffer_size() {
                    BufferSize::Fixed(frames) => Some(*frames),
                    BufferSize::Default => None,
                };
                (Format {
                    rate: cfg.sample_rate().get(),
                    channels: cfg.channel_count().get(),
                    sample: cfg.sample_format().to_string(),
                }, frames)
            }
            #[cfg(windows)]
            Stream::Exclusive(stream) => (stream.format.clone(), Some(stream.buffer_frames)),
            #[cfg(windows)]
            Stream::Direct(stream) => return stream.status.clone(),
        };
        OutputStatus {
            active: device.id.as_ref().map(ToString::to_string),
            format: Some(format),
            buffer_frames,
            using_fallback: self.using_fallback(device),
            exclusive: device.exclusive(),
            ..Default::default()
        }
    }

    pub fn selection(
        &mut self,
        state: &Mutex<SharedState>,
        select: Option<OutputPreference>,
    ) -> Result<OutputSelection> {
        #[cfg(windows)]
        let asio_drivers = super::asio::drivers();
        #[cfg(not(windows))]
        let asio_drivers = Vec::new();
        if let Some(pref) = select {
            let preferred = if pref.id.is_empty() {
                None
            } else {
                Some(
                    pref.id.parse()
                        .map_err(|_| AudioError::Rejected("无效的输出设备".into()))?,
                )
            };
            let exclusive = matches!(pref.mode, Mode::Exclusive);
            if exclusive && !cfg!(windows) {
                return Err(AudioError::Rejected("WASAPI 独占模式仅支持 Windows".into()));
            }
            if !exclusive && pref.direct != DirectOptions::default() {
                return Err(AudioError::Rejected("请先开启独占模式".into()));
            }
            let driver_changed = pref.direct.dsd_driver != self.direct.dsd_driver;
            if driver_changed && pref.direct.dsd_driver.as_ref().is_some_and(|d| !asio_drivers.contains(d)) {
                return Err(AudioError::Device("找不到指定的 ASIO 驱动，请刷新设备列表".into()));
            }
            let enabling = (pref.direct.bit_perfect && (!self.direct.bit_perfect || preferred != self.preferred))
                || (driver_changed && pref.direct.dsd_driver.is_some());
            let (signal, playing, rebuild, direct) = {
                let mut st = state.lock().unwrap();
                st.reset_transition();
                if (enabling && st.status.playing) || (st.status.loading && (enabling || self.direct != pref.direct)) {
                    return Err(AudioError::Rejected("请先暂停播放，再切换直通输出".into()));
                }
                let affected = if st.status.bit_depth == Some(1) {
                    driver_changed
                } else {
                    pref.direct.bit_perfect != self.direct.bit_perfect
                };
                let rebuild = st.file.as_ref().filter(|_| affected && st.sink.is_some()).map(|file| {
                    (progressive::Input::from_file(file), st.normalize, st.effects.clone(), st.active_generation)
                });
                (st.signal(), st.status.playing, rebuild, st.status.direct)
            };
            if let Some((input, normalize, effects, generation)) = rebuild {
                let (playback, audio) = input.prepare(None, normalize, &pref.direct)?;
                self.release();
                let (sink, next) = match audio.decoder {
                    #[cfg(windows)]
                    SourceData::Direct(track) => (Sink::Direct(track), None),
                    SourceData::Mixed(pcm) => {
                        let device = Device::open(preferred.as_ref(), &pref.mode, Some(playback.signal()))?;
                        let player = effects.player(device.mixer(), pcm.amplify(audio.gain),
                            audio.status.duration_sec, playback.clock.clone());
                        (Sink::Mixed(player), Some(device))
                    }
                };
                let mut st = state.lock().unwrap();
                if st.active_generation != generation || st.status.loading || st.sink.is_none() || (enabling && st.status.playing) {
                    return Err(AudioError::Rejected("播放状态已变化，请重试".into()));
                }
                self.storage.save_setting(KEY, &pref)?;
                playback.clock.request_seek(Duration::from_secs_f64(st.position()));
                st.sink.take().unwrap().stop();
                st.file.as_mut().unwrap().progressive.as_mut().unwrap().replace(playback);
                st.gain = audio.gain;
                st.status.gain = audio.status.gain;
                st.status.channels = audio.status.channels;
                st.status.decoded_rate_hz = audio.status.decoded_rate_hz;
                st.status.direct = !matches!(sink, Sink::Mixed(_));
                sink.set_volume(st.status.volume);
                if st.status.playing { sink.play(); }
                st.sink = Some(Arc::new(sink));
                st.reset_transition();
                self.active = next;
            } else if direct && playing {
                // Changing the other format's preference does not restart a direct stream.
                self.storage.save_setting(KEY, &pref)?;
            } else if (exclusive && !playing)
                || (preferred.is_none() && !matches!(pref.mode, Mode::Custom { .. }) && signal.is_none())
            {
                self.storage.save_setting(KEY, &pref)?;
                self.release();
            } else {
                // Shared and exclusive clients cannot overlap on the same endpoint.
                if exclusive || self.active.as_ref().is_some_and(Device::exclusive) {
                    self.release();
                }
                let next = Device::open(preferred.as_ref(), &pref.mode, signal)?;
                self.switch(state, next, Some(&pref))?;
            }
            self.preferred = preferred;
            self.mode = pref.mode;
            self.direct = pref.direct;
            let mut st = state.lock().unwrap();
            st.direct = self.options();
            if !st.status.playing && exclusive {
                self.release();
            }
            st.status.output = self.current();
            st.changed();
        }
        Ok(OutputSelection {
            preference: OutputPreference {
                id: self.preferred.as_ref().map(ToString::to_string).unwrap_or_default(),
                mode: self.mode.clone(),
                direct: self.options(),
            },
            asio_drivers,
            current: self.current(),
        })
    }

    pub fn follow_device(&mut self, state: &Mutex<SharedState>, check_default: bool) {
        let (signal, position) = {
            let mut st = state.lock().unwrap();
            if st.sink.is_none() || (!st.status.playing && matches!(self.mode, Mode::Exclusive)) {
                if st.status.output.format.is_some() {
                    // Pausing releases exclusive ownership, not the device's lyric calibration.
                    let mut inactive = OutputStatus::default();
                    if st.sink.is_some() {
                        inactive.active = st.status.output.active.take();
                        inactive.dsd_driver = st.status.output.dsd_driver.take();
                    }
                    st.status.output = inactive;
                    st.changed();
                }
                drop(st);
                self.release();
                return;
            }
            #[cfg(windows)]
            if let Some(Sink::Direct(track)) = st.sink.as_deref() {
                // Never reroute a full-scale stream on default-device changes.
                if self.active.is_some() { return; }
                let track = track.clone();
                drop(st);
                let device = Device::direct(self.preferred.as_ref(), &self.direct, track.clone());
                let mut st = state.lock().unwrap();
                if !st.status.playing || !matches!(st.sink.as_deref(), Some(Sink::Direct(t)) if Arc::ptr_eq(t, &track)) {
                    return;
                }
                match device {
                    Ok(device) => {
                        self.active = Some(device);
                        st.status.output = self.current();
                        st.changed();
                    }
                    Err(e) => st.fail_playback(e.to_string()),
                }
                return;
            }
            if !check_default && self.active.as_ref().is_some_and(|d| !d.disconnected()) {
                return;
            }
            let Some(signal) = st.signal() else { return };
            let position = match st.sink.as_deref() {
                Some(Sink::Mixed(player)) if st.status.playing => Some(player.get_pos()),
                _ => None,
            };
            (signal, position)
        };
        if let Some(active) = &self.active {
            // Some drivers stop calling the render callback without reporting removal.
            let stalled = position.is_some() && self.last_position == position;
            self.last_position = position;
            let pinned = self.preferred.is_some() && self.preferred == active.id;
            let following = active.alternate_for.as_ref().or(active.id.as_ref());
            if !active.disconnected() && !stalled
                && (pinned || default_id().is_none_or(|id| Some(&id) == following))
            {
                return;
            }
            if active.disconnected() || stalled {
                self.release();
            }
        }
        match self.prepare_recovery(signal).and_then(|next| self.switch(state, next, None)) {
            Ok(()) => {
                let mut st = state.lock().unwrap();
                st.status.output = self.current();
                st.changed();
            }
            Err(error) if self.active.is_none() => {
                state.lock().unwrap().fail_playback(format!("恢复音频输出失败：{error}"));
            }
            // Keep the old output if only the new default failed.
            Err(_) => {}
        }
    }

    fn prepare_recovery(&self, signal: Signal) -> Result<Device> {
        let preferred = self.preferred.as_ref();
        let mut mode = &self.mode;
        if matches!(mode, Mode::Custom { .. }) {
            if let Ok(device) = Device::open(preferred, mode, Some(signal)) {
                return Ok(device);
            }
            mode = &Mode::Auto;
        }
        let result = Device::open(preferred, mode, Some(signal));
        if let (Err(_), Some(id)) = (&result, preferred) {
            if matches!(mode, Mode::Exclusive) && cpal::default_host().device_by_id(id).is_some() {
                return result;
            }
            return Device::open(None, &Mode::Auto, None);
        }
        result
    }

    fn switch(
        &mut self,
        state: &Mutex<SharedState>,
        next: Device,
        save: Option<&OutputPreference>,
    ) -> Result<()> {
        let current = {
            let mut st = state.lock().unwrap();
            st.reset_transition();
            st.sink.as_ref().zip(st.file.as_ref()).map(|(sink, file)| {
                (
                    sink.clone(),
                    file.progressive.as_ref().unwrap().reopen(&file.path, file.memory.clone()),
                    st.gain,
                    st.effects.clone(),
                    st.status.duration_sec,
                )
            })
        };
        let replacement = if let Some((old, decoder, gain, effects, duration)) = current {
            let pcm = decoder?;
            let clock = pcm.clock.clone();
            let sink = effects.player(next.mixer(), pcm.amplify(gain), duration, clock.clone());
            Some((old, sink, clock))
        } else {
            None
        };
        // Neither a failed seek nor a failed save should interrupt the previous player.
        if let Some(pref) = save {
            self.storage.save_setting(KEY, pref)?;
        }
        if let Some((old, sink, clock)) = replacement {
            let mut st = state.lock().unwrap();
            if st.sink.as_ref().is_some_and(|s| Arc::ptr_eq(s, &old)) {
                old.stop();
                let playback = st.file.as_mut().unwrap().progressive.as_mut().unwrap();
                if let Some(time) = playback.clock.pending_seek().filter(|&t| t != clock.position()) {
                    clock.request_seek(time);
                }
                playback.clock = clock;
                sink.set_volume(st.status.volume);
                if st.status.playing {
                    sink.play();
                }
                st.sink = Some(Arc::new(Sink::Mixed(sink)));
                st.reset_transition();
                st.changed();
                drop(st);
                self.active = Some(next);
                self.last_position = None;
                return Ok(());
            }
        }
        self.release();
        Ok(())
    }
}
