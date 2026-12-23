use super::{open_decoder, AudioEngine, AudioError, AudioRequest, Result, SharedState, Storage};
use rodio::cpal::{
    self,
    traits::{DeviceTrait, HostTrait},
    BufferSize, DeviceId, ErrorKind, SupportedBufferSize, SupportedStreamConfig,
};
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Source};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const KEY: &str = "output_device";

const BUFFER_MS: [u32; 8] = [10, 20, 30, 50, 100, 200, 500, 1000];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Format {
    rate: u32,
    channels: u16,
    sample: String,
}

impl From<SupportedStreamConfig> for Format {
    fn from(config: SupportedStreamConfig) -> Self {
        Self {
            rate: config.sample_rate(),
            channels: config.channels(),
            sample: config.sample_format().to_string(),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
enum Mode {
    #[default]
    Auto,
    Compatible,
    Custom {
        format: Format,
        #[serde(rename = "bufferMs")]
        buffer_ms: Option<u32>,
    },
}

#[derive(Default, Deserialize, Serialize)]
pub struct OutputPreference {
    id: String,
    #[serde(flatten)]
    mode: Mode,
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
    active: Option<String>,
    format: Option<Format>,
    buffer_frames: Option<u32>,
    using_fallback: bool,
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
                        format: cfg.into(),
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

pub(super) struct Device {
    pub stream: MixerDeviceSink,
    id: Option<DeviceId>,
    lost: Arc<AtomicBool>,
    alternate_for: Option<DeviceId>,
    custom: bool,
}

impl Device {
    fn open(preferred: Option<&DeviceId>, mode: &Mode) -> Result<Self> {
        let host = cpal::default_host();
        let device = match preferred {
            Some(id) => host.device_by_id(id).filter(DeviceTrait::supports_output),
            None => host.default_output_device(),
        };
        let result = device
            .ok_or_else(|| AudioError::Device("输出设备未连接，请刷新设备列表".into()))
            .and_then(|device| Self::connect(device, mode));
        if preferred.is_some() || matches!(mode, Mode::Custom { .. }) {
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
                .find_map(|d| Self::connect(d, mode).ok())
                .ok_or(error)?;
            next.alternate_for = default;
            Ok(next)
        })
    }

    fn connect(device: cpal::Device, mode: &Mode) -> Result<Self> {
        let id = device.id().ok();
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
            Mode::Auto | Mode::Compatible => {
                let builder = DeviceSinkBuilder::from_device(device)
                    .map_err(|e| AudioError::Device(format!("无法读取设备格式：{e}")))?;
                if matches!(mode, Mode::Compatible) {
                    builder.with_buffer_size(BufferSize::Default)
                } else {
                    builder
                }
            }
        };
        let lost = Arc::new(AtomicBool::new(false));
        let signal = lost.clone();
        let builder = builder.with_error_callback(move |err| match err.kind() {
            ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
            _ => signal.store(true, Relaxed),
        });
        let custom = matches!(mode, Mode::Custom { .. });
        let stream = if custom {
            // Never save a custom format just because a different format opened.
            builder.open_stream()
        } else {
            builder.open_sink_or_fallback()
        }
        .map_err(|e| AudioError::Device(format!("无法打开输出设备：{e}")))?;
        Ok(Self { stream, id, lost, alternate_for: None, custom })
    }

    fn disconnected(&self) -> bool {
        self.lost.load(Relaxed)
    }
}

pub(super) struct Route {
    storage: Arc<Storage>,
    preferred: Option<DeviceId>,
    mode: Mode,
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
        let (preferred, mode) = match storage.setting::<Saved>(KEY) {
            Ok(Some(Saved::Current(pref))) if pref.id.is_empty() => (None, pref.mode),
            Ok(Some(Saved::Current(pref))) => match pref.id.parse() {
                Ok(id) => (Some(id), pref.mode),
                Err(_) => (None, Mode::Auto),
            },
            Ok(Some(Saved::Legacy(id))) => (id.parse().ok(), Mode::Auto),
            Ok(None) | Err(music_storage::StorageError::Json(_)) => (None, Mode::Auto),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            storage,
            preferred,
            mode,
            active: None,
            last_position: None,
        })
    }

    pub fn release(&mut self) {
        self.active = None;
        self.last_position = None;
    }

    // Retry a missing preference at track boundaries, not on every device check.
    pub fn prepare_playback(&self) -> Result<Option<Device>> {
        let Some(active) = self.active.as_ref().filter(|d| !d.disconnected()) else {
            return self.prepare_recovery().map(Some);
        };
        if self.using_fallback(active) {
            return Ok(Device::open(self.preferred.as_ref(), &self.mode).ok());
        }
        Ok(None)
    }

    fn using_fallback(&self, active: &Device) -> bool {
        self.preferred.as_ref().is_some_and(|id| Some(id) != active.id.as_ref())
            || (matches!(self.mode, Mode::Custom { .. }) && !active.custom)
            || active.alternate_for.is_some()
    }

    pub fn selection(
        &mut self,
        state: &Mutex<SharedState>,
        select: Option<OutputPreference>,
    ) -> Result<OutputSelection> {
        if let Some(pref) = select {
            let preferred = if pref.id.is_empty() {
                None
            } else {
                Some(
                    pref.id.parse()
                        .map_err(|_| AudioError::Rejected("无效的输出设备".into()))?,
                )
            };
            if preferred.is_none()
                && !matches!(pref.mode, Mode::Custom { .. })
                && state.lock().unwrap().sink.is_none()
            {
                self.storage.save_setting(KEY, &pref)?;
                self.release();
            } else {
                let next = Device::open(preferred.as_ref(), &pref.mode)?;
                self.switch(state, next, Some(&pref))?;
            }
            self.preferred = preferred;
            self.mode = pref.mode;
        }
        let active = self.active.as_ref().filter(|d| !d.disconnected());
        let config = active.map(|d| d.stream.config());
        Ok(OutputSelection {
            preference: OutputPreference {
                id: self.preferred.as_ref().map(ToString::to_string).unwrap_or_default(),
                mode: self.mode.clone(),
            },
            active: active.and_then(|d| d.id.as_ref()).map(ToString::to_string),
            format: config.map(|cfg| Format {
                rate: cfg.sample_rate().get(),
                channels: cfg.channel_count().get(),
                sample: cfg.sample_format().to_string(),
            }),
            buffer_frames: config.and_then(|cfg| match cfg.buffer_size() {
                BufferSize::Fixed(frames) => Some(*frames),
                BufferSize::Default => None,
            }),
            using_fallback: active.is_some_and(|d| self.using_fallback(d)),
        })
    }

    pub fn follow_device(&mut self, state: &Mutex<SharedState>) {
        let Some(active) = &self.active else {
            return;
        };
        // Some drivers stop calling the render callback without reporting removal.
        let position = {
            let st = state.lock().unwrap();
            st.sink
                .as_ref()
                .filter(|_| st.status.playing)
                .map(|s| s.get_pos())
        };
        let stalled = position.is_some() && self.last_position == position;
        self.last_position = position;
        let lost = active.disconnected() || stalled;
        let pinned = self.preferred.is_some() && self.preferred == active.id;
        let following = active.alternate_for.as_ref().or(active.id.as_ref());
        if !lost && (pinned || default_id().is_none_or(|id| Some(&id) == following)) {
            return;
        }
        if let Err(error) = self.prepare_recovery().and_then(|next| self.switch(state, next, None)) {
            // A failed default-device change needn't interrupt an otherwise working output.
            if lost {
                state.lock().unwrap().fail_playback(format!("恢复音频输出失败：{error}"));
                self.release();
            }
        }
    }

    fn prepare_recovery(&self) -> Result<Device> {
        let preferred = self.preferred.as_ref();
        let mut mode = &self.mode;
        if matches!(mode, Mode::Custom { .. }) {
            if let Ok(device) = Device::open(preferred, mode) {
                return Ok(device);
            }
            mode = &Mode::Auto;
        }
        if preferred.is_some() {
            if let Ok(device) = Device::open(preferred, mode) {
                return Ok(device);
            }
        }
        Device::open(None, mode)
    }

    fn switch(
        &mut self,
        state: &Mutex<SharedState>,
        next: Device,
        save: Option<&OutputPreference>,
    ) -> Result<()> {
        let current = {
            let st = state.lock().unwrap();
            st.sink.as_ref().zip(st.file.as_ref()).map(|(sink, file)| {
                (
                    sink.clone(),
                    file.path.clone(),
                    file.memory.clone(),
                    file.progressive.as_ref().map(|p| p.reopen(&file.path)),
                    st.gain,
                    st.effects.clone(),
                    st.status.duration_sec,
                )
            })
        };
        let replacement = if let Some((old, path, memory, progressive, gain, effects, duration)) = current {
            let (decoder, clock): (Box<dyn Source + Send>, _) = match progressive {
                Some(source) => {
                    let pcm = source?;
                    let clock = pcm.clock.clone();
                    (Box::new(pcm), Some(clock))
                }
                None => (Box::new(open_decoder(&path, memory)?), None),
            };
            let sink = effects.player(next.stream.mixer(), decoder.amplify(gain), duration, clock.clone());
            let pos = old.get_pos();
            if clock.is_none() && !pos.is_zero() {
                sink.try_seek(pos)
                    .map_err(|e| AudioError::Rejected(format!("恢复播放进度失败：{e}")))?;
            }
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
                if let Some(clock) = clock {
                    st.file.as_mut().unwrap().progressive.as_mut().unwrap().clock = clock;
                }
                sink.set_volume(st.status.volume);
                if st.status.playing {
                    sink.play();
                }
                st.sink = Some(Arc::new(sink));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_output_survives_restart_and_can_be_cleared_without_hardware() {
        let storage = Arc::new(Storage::open_in_memory().unwrap());
        let id = DeviceId::new(cpal::default_host().id(), "missing-output").to_string();
        storage.save_setting(KEY, &id).unwrap();
        let state = Mutex::new(SharedState::default());
        let mut route = Route::new(storage.clone()).unwrap();
        let invalid = OutputPreference { id: "invalid".into(), mode: Mode::Auto };
        assert!(route.selection(&state, Some(invalid)).is_err());
        assert_eq!(route.selection(&state, None).unwrap().preference.id, id);
        assert_eq!(storage.setting::<String>(KEY).unwrap(), Some(id));
        route.selection(&state, Some(OutputPreference::default())).unwrap();
        let restarted = Route::new(storage).unwrap();
        assert!(restarted.preferred.is_none());
        assert!(matches!(restarted.mode, Mode::Auto));
    }

    #[test]
    fn custom_stream_requires_one_supported_combination() {
        let range = SupportedBufferSize::Range { min: 128, max: 4096 };
        let stereo = SupportedStreamConfig::new(2, 44100, range, cpal::SampleFormat::I16);
        let mono = SupportedStreamConfig::new(1, 48000, range, cpal::SampleFormat::F32);
        let pick = |format: &Format, buffer| custom_config([stereo, mono].into_iter(), format, buffer);
        let mut format = Format::from(stereo);
        assert_eq!(pick(&format, Some(50)).unwrap(), (stereo, BufferSize::Fixed(2205)));
        assert!(pick(&format, Some(100)).is_err());
        assert!(pick(&format, Some(0)).is_err());
        format.rate = 48000;
        assert!(pick(&format, None).is_err());
        format.channels = 1;
        assert!(pick(&format, None).is_err());
        format.sample = "f32".into();
        assert_eq!(pick(&format, None).unwrap(), (mono, BufferSize::Default));
    }

    #[test]
    fn saved_custom_format_survives_a_missing_device_and_can_be_reset() {
        let storage = Arc::new(Storage::open_in_memory().unwrap());
        let pref = OutputPreference {
            id: DeviceId::new(cpal::default_host().id(), "missing-output").to_string(),
            mode: Mode::Custom {
                format: Format { rate: 48000, channels: 2, sample: "i16".into() },
                buffer_ms: Some(100),
            },
        };
        storage.save_setting(KEY, &pref).unwrap();
        let state = Mutex::new(SharedState::default());
        let mut route = Route::new(storage.clone()).unwrap();
        let saved = route.selection(&state, None).unwrap().preference;
        assert_eq!(saved.id, pref.id);
        assert!(matches!(saved.mode, Mode::Custom {
            format: Format { rate: 48000, channels: 2, ref sample },
            buffer_ms: Some(100),
        } if sample == "i16"));
        let compatible = OutputPreference { id: String::new(), mode: Mode::Compatible };
        route.selection(&state, Some(compatible)).unwrap();
        let restarted = Route::new(storage).unwrap();
        assert!(restarted.preferred.is_none());
        assert!(matches!(restarted.mode, Mode::Compatible));
    }
}
