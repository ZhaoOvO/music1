use super::{asio, progressive::Clock, AudioError, Result};
use karbon_audio::decoder::{AudioBlock, AudioDecoder, AudioPlanes, AudioSpec, SampleFormat};
use karbon_audio::output::{open_audio_output, AudioOutput, OutputOptions};
use music_model::{OutputFormat, OutputStatus};
use rodio::cpal::DeviceId;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

// The decoder may block on a range download. Only the render thread owns the device;
// it must be able to release it on pause/stop without waiting for network I/O.
pub(super) struct Track {
    pub spec: AudioSpec,
    clock: Arc<Clock>,
    queue: Mutex<Queue>,
    pub paused: AtomicBool,
    pub muted: AtomicBool,
    pub finished: AtomicBool,
}

struct Queue {
    ready: mpsc::Receiver<Packet>,
    free: mpsc::SyncSender<Packet>,
    current: Packet,
    offset: usize,
    frame: u64,
}

struct Packet {
    serial: u64,
    frames: usize,
    data: Data,
}

enum Data {
    Pcm(Vec<Vec<i32>>),
    Dsd(Vec<Vec<u8>>),
}

impl Data {
    fn silence(spec: AudioSpec, frames: usize) -> Self {
        let channels = usize::from(spec.channels);
        match spec.format {
            SampleFormat::Dsd => Self::Dsd(vec![vec![0x69; frames.div_ceil(8)]; channels]),
            _ => Self::Pcm(vec![vec![0; frames]; channels]),
        }
    }
}

impl Packet {
    fn read(&mut self, decoder: &mut dyn AudioDecoder, spec: AudioSpec) -> io::Result<()> {
        self.frames = 0;
        while let Some(block) = decoder.next_block()? {
            if block.frames == 0 { continue; }
            if block.spec != spec {
                return Err(io::Error::other("直通播放中音频格式发生变化"));
            }
            self.frames = block.frames;
            match (&mut self.data, block.planes) {
                (Data::Pcm(dest), AudioPlanes::Int(src)) => copy_planes(dest, src, block.frames)?,
                (Data::Dsd(dest), AudioPlanes::Dsd(src)) => {
                    copy_planes(dest, src, block.frames.div_ceil(8))?;
                    // Partial last bytes contain padding, not part of the DSD programme.
                    if block.frames % 8 != 0 {
                        let mask = 0xff << (8 - block.frames % 8);
                        for plane in dest {
                            let last = &mut plane[block.frames / 8];
                            *last = (*last & mask) | (0x69 & !mask);
                        }
                    }
                }
                _ => return Err(io::Error::other("直通数据与音源格式不一致")),
            }
            break;
        }
        Ok(())
    }
}

fn copy_planes<T: Copy>(dest: &mut [Vec<T>], src: &[Vec<T>], count: usize) -> io::Result<()> {
    if dest.len() != src.len() || src.iter().any(|v| v.len() < count) {
        return Err(io::Error::other("音频数据不完整"));
    }
    for (to, from) in dest.iter_mut().zip(src) {
        to.clear();
        to.extend_from_slice(&from[..count]);
    }
    Ok(())
}

impl Track {
    pub fn new(mut decoder: Box<dyn AudioDecoder>, clock: Arc<Clock>) -> Result<Arc<Self>> {
        let spec = decoder.spec();
        let packet = || Packet { serial: 0, frames: 0, data: Data::silence(spec, 0) };
        let mut current = packet();
        current.read(&mut *decoder, spec)?;
        if current.frames == 0 {
            return Err(AudioError::Rejected("音频内容为空".into()));
        }
        const SLOTS: usize = 6;
        let (free, requests) = mpsc::sync_channel::<Packet>(SLOTS);
        let (send, ready) = mpsc::sync_channel(SLOTS);
        for _ in 1..SLOTS { free.try_send(packet()).unwrap(); }
        let worker = clock.clone();
        thread::Builder::new().name("music1-direct-decode".into()).spawn(move || {
            let mut serial = 0;
            while let Ok(mut packet) = requests.recv() {
                packet.serial = worker.serial.load(Acquire);
                let mut read = || -> io::Result<()> {
                    if serial != packet.serial {
                        let frame = worker.seek_to.load(Relaxed);
                        let actual = decoder.seek(frame)?;
                        if actual != frame && decoder.total_frames() != Some(actual) {
                            return Err(io::Error::other("无法精确定位直通播放进度"));
                        }
                        serial = packet.serial;
                    }
                    packet.read(&mut *decoder, spec)
                };
                if let Err(error) = read() {
                    if packet.serial == worker.serial.load(Acquire) {
                        let _ = worker.failure.set(format!("直通解码失败：{error}"));
                        break;
                    }
                }
                if send.send(packet).is_err() { break; }
            }
        })?;
        Ok(Arc::new(Self {
            spec, clock,
            queue: Mutex::new(Queue { ready, free, current, offset: 0, frame: 0 }),
            paused: AtomicBool::new(true), muted: AtomicBool::new(true), finished: AtomicBool::new(false),
        }))
    }

    fn render(&self, output: &mut Output, closed: &AtomicBool) -> io::Result<Option<Arc<Track>>> {
        let mut queue = self.queue.lock().unwrap();
        let q = &mut *queue;
        let rate = u64::from(self.spec.sample_rate);
        let dsd = self.spec.format == SampleFormat::Dsd;
        let period = match output {
            Output::Pcm(device) => device.format().period_frames as usize,
            Output::Dsd(_) => (rate as usize / 800).max(1) * 8,
        };
        let silence = Data::silence(self.spec, period);
        let mut resume = (q.frame != 0).then(|| self.clock.position());
        while !closed.load(Acquire) {
            if self.paused.load(Acquire) {
                thread::park_timeout(Duration::from_millis(5));
                continue;
            }
            let previous = resume.take();
            let range = self.clock.repeat.frames(self.spec.sample_rate);
            let restart = range.filter(|&(_, end)| q.frame >= end).map(|(start, _)| start);
            let seek = self.clock.pending_seek().or(previous);
            if let Some(time) = seek.or(restart) {
                if seek.is_some() { output.flush()?; }
                let mut target = (time.as_secs_f64() * rate as f64).round() as u64;
                if dsd { target &= !7; }
                self.clock.seek_to.store(target, Relaxed);
                self.clock.serial.fetch_add(1, Release);
                self.clock.buffering.store(true, Relaxed);
                q.frame = target;
                q.offset = q.current.frames;
                self.clock.position.store(time.as_nanos() as u64, Relaxed);
                self.clock.seek_from.store(time.as_nanos() as u64, Relaxed);
                self.clock.finish_seek(time, Ok(()));
            }
            if q.offset == q.current.frames {
                match q.ready.try_recv() {
                    Ok(next) if next.serial != self.clock.serial.load(Relaxed) => {
                        let _ = q.free.try_send(next);
                        continue;
                    }
                    Ok(next) if next.frames == 0 => {
                        let _ = q.free.try_send(next);
                        if self.clock.pending_seek().is_some() { continue; }
                        if let Some((start, _)) = range {
                            if q.frame > (start.as_secs_f64() * rate as f64).round() as u64 {
                                self.clock.request_seek(start);
                                continue;
                            }
                        }
                        if self.clock.failure.get().is_none() {
                            if let Some(track) = self.clock.next.direct() {
                                return Ok(Some(track));
                            }
                        }
                        output.drain()?;
                        if self.clock.pending_seek().is_some() { continue; }
                        self.finished.store(true, Release);
                        break;
                    }
                    Ok(next) => {
                        let _ = q.free.try_send(std::mem::replace(&mut q.current, next));
                        q.offset = 0;
                        self.clock.buffering.store(false, Relaxed);
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        self.clock.buffering.store(true, Relaxed);
                        output.write(self.spec, &silence, 0, period)?;
                        continue;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => return Err(io::Error::other("直通解码中断")),
                }
            }
            let mut count = period.min(q.current.frames - q.offset);
            if let Some((_, end)) = range {
                let end = if dsd { end.next_multiple_of(8) } else { end };
                count = count.min(end.saturating_sub(q.frame) as usize);
            }
            let n = if self.muted.load(Relaxed) {
                output.write(self.spec, &silence, 0, count)?
            } else {
                output.write(self.spec, &q.current.data, q.offset, count)?
            };
            q.offset += n;
            q.frame += n as u64;
            let pending = match output {
                Output::Pcm(device) => device.latency_frames()?,
                Output::Dsd(device) => device.pending_bits(),
            };
            let heard = q.frame.saturating_sub(pending);
            let ns = (u128::from(heard) * 1_000_000_000 / u128::from(rate)) as u64;
            self.clock.position.fetch_max(ns, Relaxed);
            self.clock.seek_from.store(self.clock.position.load(Relaxed), Relaxed);
        }
        Ok(None)
    }
}

enum Output {
    Pcm(Box<dyn AudioOutput>),
    Dsd(asio::Output),
}

impl Output {
    fn open(spec: AudioSpec, endpoint: Option<DeviceId>, driver: Option<String>) -> io::Result<(Self, OutputStatus)> {
        let mut status = OutputStatus { exclusive: true, bit_perfect: true, ..Default::default() };
        let mut format = OutputFormat { rate: spec.sample_rate, channels: spec.channels, sample: String::new() };
        let output = match spec.format {
            SampleFormat::Dsd => {
                let name = driver.ok_or_else(|| io::Error::other("请选择原生 DSD 的 ASIO 驱动"))?;
                let device = asio::Output::open(&name, spec.sample_rate, spec.channels)?;
                status.dsd_driver = Some(name);
                format.sample = "dsd1".into();
                Self::Dsd(device)
            }
            SampleFormat::Int { bits: bits @ 1..=32 } => {
                let id = endpoint.ok_or_else(|| io::Error::other("未连接指定的输出设备"))?;
                let options = OutputOptions {
                    device_id: Some(id.id().to_owned()), exclusive: true, strict_exclusive: true,
                    ..Default::default()
                };
                let mut device = open_audio_output(spec, &options).map_err(|error| {
                    if error.kind() == io::ErrorKind::Unsupported {
                        io::Error::new(error.kind(), "此设备不支持歌曲的原生格式")
                    } else { error }
                })?;
                let hw = device.format();
                // The backend can open a default device for a missing ID even in strict mode.
                if !hw.exclusive || !hw.bit_perfect || hw.sample.is_float() || hw.dop
                    || hw.sample_rate != spec.sample_rate || hw.valid_bits < bits || hw.channels != spec.channels
                    || hw.note.as_deref().is_some_and(|s| s.contains(id.id()))
                {
                    return Err(io::Error::other("设备不可用或不能保持原采样率、有效位深和声道数"));
                }
                status.active = Some(id.to_string());
                status.buffer_frames = Some(hw.buffer_frames);
                format.sample = format!("i{}", hw.valid_bits);
                device.set_dither(false);
                Self::Pcm(device)
            }
            _ => return Err(io::Error::other("不支持此直通格式")),
        };
        status.format = Some(format);
        Ok((output, status))
    }

    fn write(&mut self, spec: AudioSpec, data: &Data, offset: usize, frames: usize) -> io::Result<usize> {
        match (self, data) {
            (Self::Pcm(out), Data::Pcm(planes)) => {
                let block = AudioBlock { spec, frames: offset + frames, planes: AudioPlanes::Int(planes) };
                out.write(&block, offset)
            }
            (Self::Dsd(out), Data::Dsd(planes)) => {
                out.write(planes, offset / 8, frames.div_ceil(8))?;
                Ok(frames)
            }
            _ => Err(io::Error::other("设备与直通音频格式不符")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self { Self::Pcm(out) => out.flush(), Self::Dsd(out) => out.flush() }
    }

    fn drain(&mut self) -> io::Result<()> {
        match self { Self::Pcm(out) => out.drain(), Self::Dsd(out) => out.drain() }
    }
}

pub(super) struct Stream {
    pub status: OutputStatus,
    closed: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Stream {
    pub fn open(track: Arc<Track>, endpoint: Option<DeviceId>, driver: Option<String>) -> Result<Self> {
        let closed = Arc::new(AtomicBool::new(false));
        let stop = closed.clone();
        let (ready, opened) = mpsc::sync_channel(0);
        let spec = track.spec;
        let worker = thread::Builder::new().name("music1-direct".into()).spawn(move || {
            let (mut output, status) = match Output::open(spec, endpoint, driver) {
                Ok(opened) => opened,
                Err(error) => { let _ = ready.send(Err(error)); return; }
            };
            if ready.send(Ok(status)).is_err() { return; }
            let mut track = track;
            loop {
                match track.render(&mut output, &stop) {
                    Ok(Some(next)) => track = next,
                    Ok(None) => break,
                    Err(error) => {
                        let _ = track.clock.failure.set(format!("直通播放中断：{error}"));
                        break;
                    }
                }
            }
        })?;
        let name = if spec.format == SampleFormat::Dsd { "ASIO 原生 DSD" } else { "PCM Bit-perfect" };
        let status = opened.recv().map_err(|_| AudioError::Device("直通播放线程已退出".into()))?
            .map_err(|e| AudioError::Device(format!("无法开启 {name}（{} Hz，{} 声道），请检查设备或关闭直通：{e}", spec.sample_rate, spec.channels)))?;
        Ok(Self { status, closed, worker: Some(worker) })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.closed.store(true, Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
