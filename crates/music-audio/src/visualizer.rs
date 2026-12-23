use super::AudioEngine;
use std::sync::{OnceLock, atomic::{AtomicU32, AtomicU64, Ordering::{Acquire, Release, Relaxed}}};
use symphonia_core::dsp::{complex::Complex, fft::Fft};

const SIZE: usize = 1024;
const BANDS: usize = 40;
const WAVE: usize = 128;

// Only an open, visible lyrics stage allocates a ring. Keep the delay line on the
// playback clock so replacement decoders cannot overwrite the active samples.
#[derive(Default)]
pub(super) struct Tap {
    samples: OnceLock<Box<[AtomicU32]>>,
    end: AtomicU64,
    until: AtomicU64,
    first: AtomicU64,
}

pub(super) struct Writer {
    channels: usize,
    stride: u32,
    frames: u32,
    mix: f32,
    cursor: u64,
    reset: bool,
}

fn stride(rate: u32) -> u32 { rate.div_ceil(24000) }

impl Writer {
    pub(super) fn new(rate: u32, channels: usize) -> Self {
        Self { channels, stride: stride(rate), frames: 0, mix: 0., cursor: 0, reset: true }
    }

    pub(super) fn reset(&mut self) {
        self.frames = 0;
        self.mix = 0.;
        self.reset = true;
    }

    #[inline]
    pub(super) fn push(&mut self, tap: &Tap, channel: usize, sample: f32) {
        if self.cursor >= tap.until.load(Relaxed) {
            if !self.reset { self.reset(); }
            return;
        }
        self.mix += sample;
        if channel + 1 != self.channels { return; }
        self.frames += 1;
        if self.frames != self.stride { return; }
        let Some(samples) = tap.samples.get() else { self.reset(); return };
        if self.reset {
            tap.first.store(self.cursor, Release);
            self.reset = false;
        }
        let value = self.mix / (self.channels as f32 * self.stride as f32);
        samples[self.cursor as usize % samples.len()].store(value.to_bits(), Relaxed);
        self.cursor += 1;
        tap.end.store(self.cursor, Release);
        self.frames = 0;
        self.mix = 0.;
    }
}

impl AudioEngine {
    pub fn visualizer_frame(&self, mode: u8) -> Option<(f32, Vec<u8>)> {
        let (clock, rate, delay) = {
            let st = self.state.lock().unwrap();
            let clock = st.clock()?;
            if !st.status.playing || st.status.direct || clock.buffering.load(Relaxed) || clock.pending_seek().is_some() {
                return None;
            }
            (clock.clone(), st.status.decoded_rate_hz?, st.output_delay() + st.lyric_delay())
        };
        clock.visualizer.snapshot(rate, delay, mode)
    }
}

impl Tap {
    fn snapshot(&self, rate: u32, delay: f64, mode: u8) -> Option<(f32, Vec<u8>)> {
        if mode > 3 || rate == 0 { return None; }
        let rate = f64::from(rate) / f64::from(stride(rate));
        let ring = self.samples.get_or_init(|| (0..(rate * 4.) as usize + SIZE).map(|_| AtomicU32::new(0)).collect());
        let end = self.end.load(Acquire);
        // If a webview closes unexpectedly, stop recording within half a second.
        self.until.store(end + (rate / 2.) as u64, Release);
        let delay = (delay.clamp(0., 3.5) * rate).round() as u64;
        let start = end.checked_sub(delay + SIZE as u64)?;
        if start < self.first.load(Acquire) { return None; }
        let mut data = [0f32; SIZE];
        let mut energy = 0.;
        for (i, dst) in data.iter_mut().enumerate() {
            *dst = f32::from_bits(ring[(start as usize + i) % ring.len()].load(Relaxed));
            energy += *dst * *dst;
        }
        if start < self.first.load(Acquire) || self.end.load(Acquire) - start > ring.len() as u64 { return None; }
        let level = (energy / SIZE as f32).sqrt().min(1.);
        let mut values = Vec::with_capacity(if mode & 1 != 0 { BANDS } else { 0 } + if mode & 2 != 0 { WAVE } else { 0 });
        if mode & 1 != 0 {
            static FFT: OnceLock<(Fft, [f32; SIZE])> = OnceLock::new();
            let (fft, window) = FFT.get_or_init(|| (Fft::new(SIZE), std::array::from_fn(|i| {
                0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos()
            })));
            let mut bins = std::array::from_fn::<_, SIZE, _>(|i| Complex::new(data[i] * window[i], 0.));
            fft.fft_inplace(&mut bins);
            let mut lo = 1;
            for i in 1..=BANDS {
                let hi = (lo + 1).max(((SIZE as f32 / 2.).powf(i as f32 / BANDS as f32)).round() as usize);
                let power = bins[lo..hi].iter().map(|c| c.re * c.re + c.im * c.im).fold(0., f32::max);
                let db = 10. * (power * (4. / SIZE as f32).powi(2)).log10();
                values.push(((db + 72.) * (255. / 72.)) as u8);
                lo = hi;
            }
        }
        if mode & 2 != 0 {
            for chunk in data.chunks_exact(SIZE / WAVE) {
                let peak = chunk.iter().copied().max_by(|a,b| a.abs().total_cmp(&b.abs())).unwrap();
                values.push((128. + peak * 127.) as u8);
            }
        }
        Some((level, values))
    }
}
