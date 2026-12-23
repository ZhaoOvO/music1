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

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::{buffer::SamplesBuffer, mixer::mixer, source::SineWave};

    fn tone_energy(controls: &Arc<Controls>, tone: f32) -> f32 {
        let source = SineWave::new(tone).amplify(0.25);
        Equalizer::new(source, controls.clone(), 0.0, None)
            .skip(2400)
            .take(4800)
            .map(|s| s * s)
            .sum()
    }

    #[test]
    fn each_preset_emphasizes_its_band() {
        let controls = Arc::new(Controls::default());
        for (preset, frequency) in [("bass", 60.0), ("vocal", 1000.0), ("treble", 12000.0)] {
            controls.set_effect(preset).unwrap();
            for tone in [60.0, 1000.0, 12000.0] {
                let energy = tone_energy(&controls, tone);
                // An unfiltered tone of this amplitude has energy 150 over 4800 samples.
                if tone == frequency {
                    assert!(energy > 210.0, "{preset} at {tone} Hz: {energy}");
                } else {
                    assert!(energy < 150.0, "{preset} at {tone} Hz: {energy}");
                }
            }
        }
    }

    #[test]
    fn genre_presets_have_distinct_band_balance_and_keep_peak_headroom() {
        let controls = Arc::new(Controls::default());
        for (preset, tones) in [
            ("pop", [1000.0, 12000.0, 60.0]),
            ("rock", [12000.0, 60.0, 1000.0]),
            ("classical", [12000.0, 1000.0, 60.0]),
            ("jazz", [60.0, 1000.0, 12000.0]),
            ("electronic", [60.0, 12000.0, 1000.0]),
        ] {
            controls.set_effect(preset).unwrap();
            let [strong, middle, weak] = tones.map(|hz| tone_energy(&controls, hz));
            assert!(strong > middle * 1.15 && middle > weak * 1.15, "{preset}");

            let mut step = vec![1.0; 512];
            step[256..].fill(-1.0);
            let input = SamplesBuffer::new(
                ChannelCount::new(1).unwrap(),
                SampleRate::new(48000).unwrap(),
                step,
            );
            assert!(
                Equalizer::new(input, controls.clone(), 0.0, None).all(|s| s.abs() < 1.0),
                "{preset}"
            );
        }
    }

    #[test]
    fn switching_presets_preserves_frames_and_seeking_clears_filter_history() {
        let controls = Arc::new(Controls::default());
        let mut samples = vec![0.0; 192];
        samples[..4].copy_from_slice(&[0.5, 0.25, 0.5, 0.0]);
        let input = SamplesBuffer::new(
            ChannelCount::new(2).unwrap(),
            SampleRate::new(48000).unwrap(),
            samples,
        );
        let mut source = Equalizer::new(input, controls.clone(), 0.0, None);
        assert_eq!(source.next(), Some(0.5));
        controls.set_effect("bass").unwrap();
        assert_eq!(source.next(), Some(0.25));
        assert!(controls.set_effect("unknown").is_err());
        assert!(source.next().unwrap() < 0.5);
        assert_eq!(source.next(), Some(0.0));
        assert!(source.next().unwrap() > 0.0);
        assert_eq!(source.next(), Some(0.0));
        source.try_seek(Duration::from_millis(1)).unwrap();
        assert_eq!([source.next(), source.next()], [Some(0.0), Some(0.0)]);
        controls.set_effect("original").unwrap();
        source.try_seek(Duration::ZERO).unwrap();
        assert_eq!([source.next(), source.next()], [Some(0.5), Some(0.25)]);
    }

    #[test]
    fn fade_tracks_seeks_and_toggles_only_between_stereo_frames() {
        let controls = Arc::new(Controls::default());
        let input = SamplesBuffer::new(
            ChannelCount::new(2).unwrap(),
            SampleRate::new(8).unwrap(),
            vec![1.0; 64],
        );
        let mut source = Equalizer::new(input, controls.clone(), 0.0, None);
        assert_eq!(source.next(), Some(1.0));
        controls.set_fade(true);
        assert_eq!(source.next(), Some(1.0));
        for (ms, gain) in [(0, 0.0), (500, 0.5), (2000, 1.0), (3500, 0.375), (3875, 0.0)] {
            source.try_seek(Duration::from_millis(ms)).unwrap();
            assert_eq!([source.next(), source.next()], [Some(gain); 2]);
        }
        controls.set_fade(false);
        source.try_seek(Duration::ZERO).unwrap();
        assert_eq!(source.next(), Some(1.0));
    }

    #[test]
    fn short_fades_reach_full_gain_without_dropping_samples() {
        let controls = Arc::new(Controls::default());
        controls.set_fade(true);
        let input = SamplesBuffer::new(
            ChannelCount::new(1).unwrap(),
            SampleRate::new(8).unwrap(),
            vec![1.0; 5],
        );
        assert!(Equalizer::new(input, controls, 0.0, None).eq([0.0, 0.5, 1.0, 0.5, 0.0]));
    }

    #[test]
    fn unknown_or_underestimated_duration_does_not_mute_the_rest_of_the_track() {
        let controls = Arc::new(Controls::default());
        controls.set_fade(true);
        for duration in [0.0, 3.0] {
            let input = SamplesBuffer::new(
                ChannelCount::new(1).unwrap(),
                SampleRate::new(8).unwrap(),
                vec![1.0; 8],
            )
            .repeat_infinite();
            let mut source = Equalizer::new(input, controls.clone(), duration, None);
            assert_eq!(source.next(), Some(0.0));
            assert_eq!(source.nth(22), Some(if duration == 0.0 { 1.0 } else { 0.0 }));
            assert_eq!(source.nth(7), Some(1.0));
        }
    }

    #[test]
    fn changing_speed_keeps_the_player_clock_in_track_seconds() {
        let controls = Arc::new(Controls::default());
        let input = SineWave::new(440.0);
        let (mixer, mut output) = mixer(input.channels(), input.sample_rate());
        let tick = (input.sample_rate().get() / 10) as usize * input.channels().get() as usize;
        let player = controls.clone().player(&mixer, input, 0.0, None);
        player.play();
        output.nth(tick - 1);
        let start = player.get_pos();
        assert!((0.09..=0.1).contains(&start.as_secs_f64()));
        controls.set_speed(2.0).unwrap();
        for invalid in [f32::NAN, f32::INFINITY, 0.49, 2.01] {
            assert!(controls.set_speed(invalid).is_err());
        }
        output.nth(tick - 1);
        assert!((0.16..=0.21).contains(&(player.get_pos() - start).as_secs_f64()));
        player.pause();
        output.nth(tick - 1);
        let paused = player.get_pos();
        controls.set_speed(0.5).unwrap();
        output.nth(tick - 1);
        assert_eq!(player.get_pos(), paused);
        player.play();
        output.nth(tick - 1);
        assert!((0.04..=0.06).contains(&(player.get_pos() - paused).as_secs_f64()));
    }
}
