use super::{progressive::Clock, AudioError, Result};
use rodio::{mixer::Mixer, source::SeekError, ChannelCount, Player, SampleRate, Source};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

const ORIGINAL: u8 = 0;
const BASS: u8 = 1;
const VOCAL: u8 = 2;
const TREBLE: u8 = 3;
const POP: u8 = 4;
const ROCK: u8 = 5;
const CLASSICAL: u8 = 6;
const JAZZ: u8 = 7;
const ELECTRONIC: u8 = 8;

pub(super) struct Controls {
    preset: AtomicU8,
    speed: AtomicU32,
    fade: AtomicBool,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            preset: AtomicU8::new(ORIGINAL),
            speed: AtomicU32::new(1.0_f32.to_bits()),
            fade: AtomicBool::new(false),
        }
    }
}

impl Controls {
    pub(super) fn set_effect(&self, preset: &str) -> Result<()> {
        let preset = match preset {
            "original" => ORIGINAL,
            "bass" => BASS,
            "vocal" => VOCAL,
            "treble" => TREBLE,
            "pop" => POP,
            "rock" => ROCK,
            "classical" => CLASSICAL,
            "jazz" => JAZZ,
            "electronic" => ELECTRONIC,
            _ => return Err(AudioError::Rejected("无效的音效预设".into())),
        };
        self.preset.store(preset, Relaxed);
        Ok(())
    }

    pub(super) fn set_speed(&self, speed: f32) -> Result<()> {
        if !(0.5..=2.0).contains(&speed) {
            return Err(AudioError::Rejected("播放速度应在 0.5 到 2.0 之间".into()));
        }
        self.speed.store(speed.to_bits(), Relaxed);
        Ok(())
    }

    pub(super) fn set_fade(&self, enabled: bool) {
        self.fade.store(enabled, Relaxed);
    }

    fn speed(&self) -> f32 {
        f32::from_bits(self.speed.load(Relaxed))
    }

    pub(super) fn player(
        self: Arc<Self>,
        mixer: &Mixer,
        input: impl Source + Send + 'static,
        duration_sec: f64,
        clock: Option<Arc<Clock>>,
    ) -> Player {
        let (player, output) = Player::new();
        player.pause();
        player.append(Equalizer::new(input, self.clone(), duration_sec, clock));
        // Resample after Player so its clock and seeks stay in the original track's timebase.
        mixer.add(
            output
                .speed(self.speed())
                .periodic_access(Duration::from_millis(5), move |s| {
                    s.set_factor(self.speed());
                }),
        );
        player
    }
}

pub(super) struct Equalizer<S> {
    input: S,
    clock: Option<Arc<Clock>>,
    controls: Arc<Controls>,
    preset: u8,
    channel: usize,
    frame: u64,
    last_frame: u64,
    fade_frames: u64,
    fade_gain: f32,
    history: Vec<[f32; 2]>,
    low: f32,
    high: f32,
    max_span: usize,
}

impl<S: Source> Equalizer<S> {
    pub(super) fn new(
        input: S,
        controls: Arc<Controls>,
        duration_sec: f64,
        clock: Option<Arc<Clock>>,
    ) -> Self {
        let channels = input.channels().get() as usize;
        let rate = input.sample_rate().get();
        let duration = input
            .total_duration()
            .filter(|d| !d.is_zero())
            .map_or(duration_sec, |d| d.as_secs_f64());
        // An unknown length still supports a fade-in. Short clips peak at their midpoint.
        let last_frame = if duration > 0.0 {
            ((duration * f64::from(rate)).round() as u64).saturating_sub(1)
        } else {
            u64::MAX
        };
        let coefficient = |hz: f32| {
            let g = (std::f32::consts::PI * (hz / rate as f32).min(0.4)).tan();
            g / (1.0 + g)
        };
        Self {
            input,
            controls,
            preset: ORIGINAL,
            channel: 0,
            frame: clock.as_ref().map_or(0, |c| {
                (c.position().as_secs_f64() * f64::from(rate)).round() as u64
            }),
            clock,
            last_frame,
            fade_frames: u64::from(rate).min(last_frame / 2),
            fade_gain: 1.0,
            history: vec![[0.0; 2]; channels],
            low: coefficient(220.0),
            high: coefficient(3500.0),
            // The mixer rechecks the output rate only between spans, even when paused.
            max_span: (rate as usize / 50).max(1) * channels,
        }
    }
}

// Bilinear one-pole low pass. Subtracting two such outputs isolates the vocal band.
fn low_pass(input: f32, state: &mut f32, coefficient: f32) -> f32 {
    let delta = (input - *state) * coefficient;
    let output = *state + delta;
    *state = output + delta;
    output
}

impl<S> Equalizer<S> {
    fn equalize(&mut self, sample: f32) -> f32 {
        let [low, high] = &mut self.history[self.channel];
        let boost = |band: f32| (sample * 0.8 + band * 0.65).clamp(-1.0, 1.0);
        let [bass, mid, treble] = match self.preset {
            BASS => return boost(low_pass(sample, low, self.low)),
            VOCAL => {
                let band = low_pass(sample, high, self.high) - low_pass(sample, low, self.low);
                return boost(band);
            }
            TREBLE => return boost(sample - low_pass(sample, high, self.high)),
            POP => [0.64, 1.00, 0.84],
            ROCK => [0.84, 0.61, 1.00],
            CLASSICAL => [0.58, 0.82, 1.00],
            JAZZ => [1.00, 0.83, 0.57],
            ELECTRONIC => [1.00, 0.48, 0.76],
            _ => return sample,
        };
        let lows = low_pass(sample, low, self.low);
        let lows_and_mids = low_pass(sample, high, self.high);
        let mixed = bass * lows + mid * (lows_and_mids - lows) + treble * (sample - lows_and_mids);
        // Soften transient overshoot above 90% without hard-clipping peaks.
        if mixed.abs() > 0.9 {
            (1.0 - 0.01 / (mixed.abs() - 0.8)).copysign(mixed)
        } else {
            mixed
        }
    }
}

impl<S: Source> Iterator for Equalizer<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let sample = self.input.next()?;
        if self.clock.as_ref().is_some_and(|clock| clock.buffering.load(Relaxed)) {
            return Some(0.0);
        }
        if self.channel == 0 {
            let preset = self.controls.preset.load(Relaxed);
            if self.preset != preset {
                self.history.fill([0.0; 2]);
                self.preset = preset;
            }
            // Duration can be an estimate; don't permanently mute an underestimated track.
            let distance = self.frame.min(self.last_frame.abs_diff(self.frame));
            self.fade_gain = if distance < self.fade_frames && self.controls.fade.load(Relaxed) {
                distance as f32 / self.fade_frames as f32
            } else {
                1.0
            };
            self.frame = self.frame.saturating_add(1);
        }
        let output = self.equalize(sample) * self.fade_gain;
        self.channel += 1;
        if self.channel == self.history.len() {
            self.channel = 0;
        }
        Some(output)
    }
}

impl<S: Source> Source for Equalizer<S> {
    fn current_span_len(&self) -> Option<usize> {
        Some(
            self.input
                .current_span_len()
                .map_or(self.max_span, |n| n.min(self.max_span)),
        )
    }

    fn channels(&self) -> ChannelCount {
        self.input.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.input.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.input.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.input.try_seek(pos)?;
        self.frame = (pos.as_secs_f64() * f64::from(self.sample_rate().get())).round() as u64;
        self.history.fill([0.0; 2]);
        self.channel = 0;
        Ok(())
    }
}
