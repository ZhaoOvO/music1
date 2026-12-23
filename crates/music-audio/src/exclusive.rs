use super::output::Signal;
use karbon_audio::decoder::{AudioBlock, AudioPlanes, AudioSpec, SampleFormat};
use karbon_audio::output::{open_audio_output, OutputOptions};
use music_model::OutputFormat;
use rodio::cpal::DeviceId;
use rodio::mixer::{mixer, Mixer};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};

pub(super) struct Stream {
    pub mixer: Mixer,
    pub format: OutputFormat,
    pub buffer_frames: u32,
    closed: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Stream {
    pub fn open(id: &DeviceId, signal: Signal, closed: Arc<AtomicBool>) -> Option<Self> {
        let options = OutputOptions {
            device_id: Some(id.id().to_owned()),
            exclusive: true,
            strict_exclusive: true,
            ..Default::default()
        };
        let (mixer, mut samples) = mixer(signal.channels, signal.rate);
        let (ready, opened) = mpsc::sync_channel(0);
        let stop = closed.clone();
        // Open, render and release on one thread: WASAPI events pace each hardware period.
        let worker = thread::Builder::new().name("music1-wasapi".into()).spawn(move || {
            let spec = AudioSpec {
                sample_rate: signal.rate.get(),
                channels: signal.channels.get(),
                format: SampleFormat::Float,
            };
            let Ok(mut output) = open_audio_output(spec, &options) else { return };
            let hw = output.format();
            // A busy endpoint can yield a shared stream even in strict mode. Use the
            // regular shared route in that case so its real format is reported.
            if !hw.exclusive || hw.sample_rate != spec.sample_rate || hw.channels != spec.channels {
                return;
            }
            let format = OutputFormat {
                rate: hw.sample_rate,
                channels: hw.channels,
                sample: if hw.sample.is_float() { "f32".into() } else { format!("i{}", hw.valid_bits) },
            };
            let frames = hw.period_frames as usize;
            let mut planes = vec![vec![0.0; frames]; usize::from(hw.channels)];
            if ready.send((format, hw.buffer_frames)).is_err() {
                return;
            }
            while !stop.load(Relaxed) {
                for frame in 0..frames {
                    for channel in &mut planes {
                        channel[frame] = samples.next().unwrap_or_default();
                    }
                }
                let block = AudioBlock { spec, frames, planes: AudioPlanes::Float(&planes) };
                if !matches!(output.write(&block, 0), Ok(n) if n == frames) {
                    stop.store(true, Relaxed);
                    break;
                }
            }
        }).ok()?;
        let (format, buffer_frames) = opened.recv().ok()?;
        Some(Self { mixer, format, buffer_frames, closed, worker: Some(worker) })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.closed.store(true, Relaxed);
        // The next sample rate cannot open until this client has released the endpoint.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
