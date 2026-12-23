use super::{progressive::Clock, AudioError, Result};
use karbon_audio::dsp::{Biquad, BiquadState, EqFilter};
use rodio::{mixer::Mixer, source::SeekError, ChannelCount, Player, SampleRate, Source};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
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
    fade: AtomicBool,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            preset: AtomicU8::new(ORIGINAL),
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

    pub(super) fn set_fade(&self, enabled: bool) {
        self.fade.store(enabled, Relaxed);
    }

    pub(super) fn fading(&self) -> bool { self.fade.load(Relaxed) }

    pub(super) fn player(
        self: Arc<Self>,
        mixer: &Mixer,
        input: rodio::source::Amplify<super::progressive::Pcm>,
        duration_sec: f64,
        clock: Arc<Clock>,
    ) -> Player {
        let player = Player::connect_new(mixer);
        player.pause();
        let source = Equalizer::new(input, self, duration_sec, clock.clone());
        player.append(super::gapless::chain(source, clock));
        player
    }
}

pub(super) struct Equalizer<S> {
    input: S,
    pub(super) clock: Arc<Clock>,
    tap: super::visualizer::Writer,
    controls: Arc<Controls>,
    preset: u8,
    channel: usize,
    frame: u64,
    last_frame: u64,
    fade_frames: u64,
    fade_gain: f32,
    current: FilterBank,
    previous: FilterBank,
    transition: u32,
    transition_frames: u32,
    max_span: usize,
}

impl<S: Source> Equalizer<S> {
    pub(super) fn new(
        input: S,
        controls: Arc<Controls>,
        duration_sec: f64,
        clock: Arc<Clock>,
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
        let preset = controls.preset.load(Relaxed);
        let mut current = FilterBank::new(channels);
        current.configure(preset, rate);
        Self {
            input,
            controls,
            preset,
            channel: 0,
            frame: (clock.position().as_secs_f64() * f64::from(rate)).round() as u64,
            tap: super::visualizer::Writer::new(rate, channels),
            clock,
            last_frame,
            fade_frames: u64::from(rate).min(last_frame / 2),
            fade_gain: 1.0,
            current,
            previous: FilterBank::new(channels),
            transition: 0,
            transition_frames: (rate / 100).max(1),
            // The mixer rechecks the output rate only between spans, even when paused.
            max_span: (rate as usize / 50).max(1) * channels,
        }
    }
}

struct FilterBank {
    filters: [Biquad; 3],
    states: Vec<[BiquadState; 3]>,
    active: bool,
}

impl FilterBank {
    fn new(channels: usize) -> Self {
        Self {
            filters: [Biquad::IDENTITY; 3],
            states: vec![Default::default(); channels],
            active: false,
        }
    }

    fn configure(&mut self, preset: u8, rate: u32) {
        self.active = preset != ORIGINAL;
        self.states.fill(Default::default());
        if !self.active {
            return;
        }
        // Low shelf, broad presence peak and high shelf, in dB.
        let [low, mid, high] = match preset {
            BASS => [7.0, 0.0, 0.0],
            VOCAL => [-2.5, 5.0, -1.0],
            TREBLE => [0.0, 0.0, 6.0],
            POP => [2.5, 3.0, 1.0],
            ROCK => [5.0, -2.0, 4.0],
            CLASSICAL => [1.0, -1.0, 3.0],
            JAZZ => [3.5, 1.5, -2.0],
            ELECTRONIC => [6.0, -3.0, 2.0],
            _ => unreachable!(),
        };
        let design = |kind, hz, gain| Biquad::design(kind, hz, gain, 0.707, rate).unwrap();
        self.filters = [
            design(EqFilter::LowShelf, 180.0, low),
            design(EqFilter::Peak, 1600.0, mid),
            design(EqFilter::HighShelf, 4800.0, high),
        ];
    }

    fn process(&mut self, channel: usize, sample: f32) -> f32 {
        if !self.active {
            return sample;
        }
        let mut value = f64::from(sample);
        for (state, filter) in self.states[channel].iter_mut().zip(&self.filters) {
            value = state.process(filter, value);
            state.flush_denormals();
        }
        // Smoothly limit boosted peaks; the original preset bypasses all processing.
        let mixed = value as f32;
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
        if self.channel == 0 {
            let target = self.clock.pending_seek().or_else(|| self.clock.repeat.frames(self.sample_rate().get())
                .filter(|&(_, end)| self.frame >= end).map(|(start, _)| start));
            if let Some(time) = target {
                let result = self.try_seek(time);
                self.clock.finish_seek(time, result);
            }
        }
        let sample = match self.input.next() {
            Some(sample) => sample,
            None => {
                // A tagged duration may be slightly longer than the last decoded frame.
                let (start, _) = self.clock.repeat.frames(self.sample_rate().get())?;
                if self.clock.failure.get().is_some() || self.frame <= (start.as_secs_f64() * f64::from(self.sample_rate().get())).round() as u64 { return None; }
                let result = self.try_seek(start);
                self.clock.finish_seek(start, result);
                self.input.next()?
            }
        };
        if self.clock.buffering.load(Relaxed) {
            self.tap.reset();
            return Some(0.0);
        }
        if self.channel == 0 {
            let preset = self.controls.preset.load(Relaxed);
            if self.preset != preset {
                self.preset = preset;
                std::mem::swap(&mut self.previous, &mut self.current);
                self.current.configure(preset, self.input.sample_rate().get());
                self.transition = self.transition_frames;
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
        let mut output = self.current.process(self.channel, sample);
        if self.transition > 0 {
            let old = self.previous.process(self.channel, sample);
            output += (old - output) * (self.transition as f32 / self.transition_frames as f32);
        }
        output *= self.fade_gain;
        self.tap.push(&self.clock.visualizer, self.channel, output);
        self.channel += 1;
        if self.channel == self.current.states.len() {
            self.channel = 0;
            self.transition = self.transition.saturating_sub(1);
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
        self.tap.reset();
        self.frame = (pos.as_secs_f64() * f64::from(self.sample_rate().get())).round() as u64;
        self.current.states.fill(Default::default());
        self.transition = 0;
        self.channel = 0;
        Ok(())
    }
}
