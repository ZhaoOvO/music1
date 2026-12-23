use super::{decoder, output::DirectOptions, properties, AudioBytes, AudioError, AudioInput, PlaybackFile, Prepared, Result, SourceData, GIB};
use lofty::probe::Probe;
use music_model::{Normalization, Quality, StreamSource};
use reqwest::{header, Client, RequestBuilder, Response, StatusCode};
use rodio::{source::SeekError, ChannelCount, SampleRate, Source};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::task::{AbortHandle, JoinHandle};

const BLOCK: u64 = 512 * 1024;

pub(super) fn check_size(len: u64) -> Result<()> {
    if len > 4 * GIB {
        return Err(AudioError::Rejected("音频文件超过 4 GB".into()));
    }
    Ok(())
}

fn get(client: &Client, stream: &StreamSource) -> RequestBuilder {
    let mut req = client.get(&stream.url);
    for (k, v) in &stream.headers {
        if !["range", "if-range", "accept-encoding"].iter().any(|h| k.eq_ignore_ascii_case(h)) {
            req = req.header(k.as_str(), v.as_str());
        }
    }
    req.header(header::ACCEPT_ENCODING, "identity")
}

fn range(resp: &Response) -> Option<(u64, u64, u64)> {
    let headers = resp.headers();
    if resp.status() != StatusCode::PARTIAL_CONTENT
        || headers.get_all(header::CONTENT_RANGE).iter().count() != 1
        || headers.get(header::CONTENT_ENCODING).is_some_and(|v| v != "identity")
    {
        return None;
    }
    let value = headers.get(header::CONTENT_RANGE)?.to_str().ok()?;
    let (span, size) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let (start, end, size) = (start.parse::<u64>().ok()?, end.parse::<u64>().ok()?, size.parse::<u64>().ok()?);
    (start <= end && end < size && resp.content_length().is_none_or(|n| n == end - start + 1))
        .then_some((start, end + 1, size))
}

pub(super) fn full_length(resp: &Response) -> Result<Option<u64>> {
    let len = match range(resp) {
        Some((0, end, len)) if end == len => Some(len),
        _ if resp.status() == StatusCode::OK && !resp.headers().contains_key(header::CONTENT_RANGE) => resp.content_length(),
        _ => return Err(AudioError::Rejected(format!("音频流 HTTP 响应不完整: {}", resp.status()))),
    };
    if let Some(len) = len {
        check_size(len)?;
    }
    Ok(len)
}

pub(super) async fn request(client: &Client, stream: &StreamSource, play: bool) -> Result<(Response, Option<u64>)> {
    if play && stream.aes_key_hex.is_none() {
        let resp = get(client, stream).header(header::RANGE, format!("bytes=0-{}", BLOCK - 1)).send().await?;
        // A server ignoring Range has already sent us the full GET. Don't request it twice.
        if resp.status() == StatusCode::OK {
            return Ok((resp, None));
        }
        if let Some((0, end, len)) = range(&resp) {
            check_size(len)?;
            if end == len {
                return Ok((resp, None));
            }
            if end == BLOCK {
                return Ok((resp, Some(len)));
            }
        }
        // Some object stores reject Range or cap its length. Retry as a normal full GET.
    }
    Ok((get(client, stream).send().await?, None))
}

struct Blocks {
    ready: Vec<bool>,
    requested: Option<usize>,
    closed: bool,
}

struct Ranges {
    len: u64,
    blocks: Mutex<Blocks>,
    changed: Condvar,
    failure: Arc<OnceLock<String>>,
}

impl Ranges {
    fn new(len: u64) -> Self {
        Self {
            len,
            blocks: Mutex::new(Blocks {
                ready: vec![false; len.div_ceil(BLOCK) as usize],
                requested: None,
                closed: false,
            }),
            changed: Condvar::new(),
            failure: Arc::default(),
        }
    }

    fn close(&self) {
        self.blocks.lock().unwrap().closed = true;
        self.changed.notify_all();
    }

    async fn fill(&self, client: Client, stream: StreamSource, mut resp: Response, handle: File) -> Result<()> {
        let validator = [header::ETAG, header::LAST_MODIFIED].into_iter().find_map(|key| {
            let value = resp.headers().get(&key)?;
            (!value.as_bytes().starts_with(b"W/")).then(|| (key, value.clone()))
        });
        let mut file = tokio::fs::File::from_std(handle);
        let mut first_missing = 0;
        let mut index = 0;
        loop {
            let start = index as u64 * BLOCK;
            let end = (start + BLOCK).min(self.len);
            if !resp.status().is_success() {
                return Err(AudioError::Rejected(format!("音频服务器返回 HTTP {}", resp.status())));
            }
            if range(&resp) != Some((start, end, self.len))
                || validator.as_ref().is_some_and(|(k, v)| resp.headers().get(k).is_some_and(|h| h != v))
            {
                return Err(AudioError::Rejected("音频分段范围或文件版本不一致".into()));
            }
            file.seek(SeekFrom::Start(start)).await?;
            let mut written = start;
            while let Some(chunk) = resp.chunk().await? {
                if chunk.len() as u64 > end - written {
                    return Err(AudioError::Rejected("音频分段过长".into()));
                }
                file.write_all(&chunk).await?;
                written += chunk.len() as u64;
            }
            if written != end {
                return Err(AudioError::Rejected("音频分段不完整".into()));
            }
            file.flush().await?;
            {
                let mut blocks = self.blocks.lock().unwrap();
                blocks.ready[index] = true;
                self.changed.notify_all();
                while blocks.ready.get(first_missing) == Some(&true) {
                    first_missing += 1;
                }
                if first_missing == blocks.ready.len() {
                    return Ok(());
                }
                // Prioritize decoder seeks, then backfill gaps so only a complete file is published.
                index = blocks.requested.take()
                    .filter(|&n| !blocks.ready[n])
                    .or_else(|| (blocks.ready.get(index + 1) == Some(&false)).then_some(index + 1))
                    .unwrap_or(first_missing);
            }
            let start = index as u64 * BLOCK;
            let end = (start + BLOCK).min(self.len) - 1;
            let mut req = get(&client, &stream).header(header::RANGE, format!("bytes={start}-{end}"));
            if let Some((_, value)) = &validator {
                req = req.header(header::IF_RANGE, value);
            }
            resp = req.timeout(Duration::from_secs(20)).send().await?;
        }
    }
}

// The decoder and metadata probe each have their own file cursor. The sparse file length
// is never evidence that a byte is present, even after a seek to the last block.
pub(super) struct Reader {
    ranges: Arc<Ranges>,
    file: File,
    pos: u64,
    probe: bool,
}

impl Reader {
    fn open(path: &Path, ranges: &Arc<Ranges>, probe: bool) -> io::Result<Self> {
        Ok(Self { ranges: ranges.clone(), file: File::open(path)?, pos: 0, probe })
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.ranges.len || buf.is_empty() {
            return Ok(0);
        }
        let index = (self.pos / BLOCK) as usize;
        let mut blocks = self.ranges.blocks.lock().unwrap();
        while !blocks.ready[index] {
            if blocks.closed {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "音频分段未完成"));
            }
            if self.probe {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            blocks.requested = Some(index);
            blocks = self.ranges.changed.wait(blocks).unwrap();
        }
        drop(blocks);
        let remaining = (BLOCK - self.pos % BLOCK).min(self.ranges.len - self.pos);
        let count = buf.len().min(remaining as usize);
        let n = match self.file.read(&mut buf[..count]) {
            Ok(n) if n > 0 => n,
            result => {
                let error = result.err().unwrap_or_else(|| io::ErrorKind::UnexpectedEof.into());
                if !self.probe && error.kind() != io::ErrorKind::Interrupted {
                    self.ranges.failure.get_or_init(|| format!("读取音频分段失败：{error}"));
                }
                return Err(error);
            }
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.ranges.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        }.ok_or(io::ErrorKind::InvalidInput)?;
        self.pos = self.file.seek(SeekFrom::Start(next))?;
        Ok(self.pos)
    }
}

struct Guard {
    ranges: Arc<Ranges>,
    abort: AbortHandle,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.abort.abort();
        self.ranges.close();
    }
}

pub(super) struct Transfer {
    guard: Guard,
    task: JoinHandle<Result<()>>,
}

impl Transfer {
    pub(super) fn start(client: Client, stream: StreamSource, resp: Response, handle: File, len: u64) -> Self {
        let ranges = Arc::new(Ranges::new(len));
        let writer = ranges.clone();
        let task = tokio::spawn(async move {
            let result = writer.fill(client, stream, resp, handle).await;
            // Rodio can turn a read error into EOF. Publish the cause before waking the decoder.
            if let Err(error) = &result {
                writer.failure.get_or_init(|| format!("音频分段下载失败，请重试：{error}"));
            }
            writer.close();
            result
        });
        Self { guard: Guard { ranges, abort: task.abort_handle() }, task }
    }

    pub(super) async fn prepare(
        self,
        path: &Path,
        quality: Quality,
        normalize: Normalization,
        direct: DirectOptions,
    ) -> Result<(Playback, Prepared, JoinHandle<Result<()>>)> {
        let input = Input { path: path.to_owned(), ranges: Some(self.guard.ranges.clone()), memory: None };
        let (mut playback, audio) = tokio::task::spawn_blocking(move || {
            input.prepare(Some(quality), normalize, &direct)
        }).await.map_err(io::Error::other)??;
        let _ = playback.clock.next.network.set(self.guard.ranges.failure.clone());
        playback.guard = Some(self.guard);
        Ok((playback, audio, self.task))
    }
}

pub(super) struct Input {
    path: PathBuf,
    memory: Option<AudioBytes>,
    ranges: Option<Arc<Ranges>>,
}

impl Input {
    pub fn from_file(file: &PlaybackFile) -> Self {
        Self {
            path: file.path.clone(),
            memory: file.memory.clone(),
            ranges: file.progressive.as_ref().and_then(|p| p.guard.as_ref()).map(|g| g.ranges.clone()),
        }
    }

    fn open(&self, probe: bool) -> io::Result<AudioInput> {
        if let Some(ranges) = &self.ranges {
            return Ok(AudioInput::Range(BufReader::new(Reader::open(&self.path, ranges, probe)?)));
        }
        Ok(match &self.memory {
            Some(bytes) => AudioInput::Memory(std::io::Cursor::new(bytes.clone())),
            None => AudioInput::Disk(BufReader::new(File::open(&self.path)?)),
        })
    }

    pub fn decode(&self) -> Result<decoder::Decoded> {
        let len = if let Some(ranges) = &self.ranges {
            ranges.len
        } else if let Some(memory) = &self.memory {
            memory.0.len() as u64
        } else {
            self.path.metadata()?.len()
        };
        decoder::decode(&self.path, len, || self.open(false))
    }

    pub fn prepare(&self, hint: Option<Quality>, normalize: Normalization, direct: &DirectOptions) -> Result<(Playback, Prepared)> {
        let status = |info| properties(
            &self.path, info, hint, self.open(true).ok().map(Probe::new), self.ranges.as_ref().map(|r| r.len),
        );
        #[cfg(windows)]
        if direct.bit_perfect || direct.dsd_driver.is_some() {
            use karbon_audio::decoder::{open_audio_decoder_from, SampleFormat};
            match open_audio_decoder_from(Box::new(self.open(false)?), Default::default()) {
                Ok(decoder) => {
                    let spec = decoder.spec();
                    let depth = match spec.format {
                        SampleFormat::Dsd if direct.dsd_driver.is_some() => Some(1),
                        SampleFormat::Int { bits } if direct.bit_perfect => Some(bits),
                        _ => None,
                    };
                    if let Some(bits) = depth {
                        let format = Format {
                            channels: ChannelCount::new(spec.channels).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?,
                            rate: SampleRate::new(spec.sample_rate).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?,
                            duration: decoder.estimated_total_frames().and_then(|n| {
                                Duration::try_from_secs_f64(n as f64 / f64::from(spec.sample_rate)).ok()
                            }),
                        };
                        let mut status = status(super::AudioInfo { rate: spec.sample_rate, depth: Some(bits), duration: format.duration });
                        status.channels = Some(spec.channels);
                        status.decoded_rate_hz = Some(spec.sample_rate);
                        let clock = Arc::new(Clock::default());
                        let track = super::direct::Track::new(decoder, clock.clone())?;
                        let audio = Prepared { decoder: SourceData::Direct(track), gain: 1.0, status };
                        return Ok((Playback { guard: None, format, clock }, audio));
                    }
                }
                Err(e) => {
                    let mut head = [0; 4];
                    self.open(false)?.read_exact(&mut head)?;
                    if (direct.dsd_driver.is_some() && matches!(&head, b"DSD " | b"FRM8"))
                        || (direct.bit_perfect && matches!(&head, b"fLaC" | b"MAC " | b"RIFF" | b"FORM" | b"wvpk" | b"TTA1"))
                    {
                        return Err(AudioError::Device(format!("无法解码直通音源，请检查文件或关闭直通：{e}")));
                    }
                }
            }
        }
        let mut decoder = self.decode()?;
        let mut status = status((&decoder).into());
        let format = Format {
            channels: decoder.source.channels(),
            rate: decoder.source.sample_rate(),
            duration: decoder.source.total_duration(),
        };
        // Keep complete frames and reuse the validated prefix instead of decoding twice.
        let channels = usize::from(format.channels.get());
        let estimate = normalize == Normalization::Estimate;
        let frames = (format.rate.get() as usize / if estimate { 2 } else { 20 }).clamp(1, 65536 / channels);
        let count = frames * channels;
        let mut samples = Vec::with_capacity(count);
        samples.extend(decoder.source.by_ref().take(count));
        if let Some(error) = decoder.failure.get() {
            return Err(AudioError::Rejected(error.clone()));
        }
        if samples.is_empty() {
            return Err(AudioError::Rejected("音频内容为空".into()));
        }
        status.channels = Some(format.channels.get());
        status.decoded_rate_hz = Some(format.rate.get());
        status.gain.mode = normalize;
        let gain = match normalize {
            Normalization::Off => 1.0,
            Normalization::Estimate => super::sample_gain(samples.iter().copied()),
            Normalization::Track | Normalization::Album => super::gain::replay(self.open(true).ok(), &mut status.gain),
        };
        status.gain.db = 20.0 * gain.log10();
        let pcm = format.source(samples, Duration::ZERO, move || Ok(decoder))?;
        let clock = pcm.clock.clone();
        Ok((Playback { guard: None, format, clock }, Prepared { decoder: SourceData::Mixed(pcm), gain, status }))
    }
}

pub(super) struct Playback {
    guard: Option<Guard>,
    format: Format,
    pub clock: Arc<Clock>,
}

impl Playback {
    pub(super) fn failure(&self) -> Option<&String> {
        self.guard.as_ref().and_then(|g| g.ranges.failure.get()).or_else(|| self.clock.failure.get())
    }

    pub(super) fn signal(&self) -> super::output::Signal {
        // Stereo endpoints normally reject a one-channel WASAPI exclusive stream.
        super::output::Signal {
            rate: self.format.rate,
            channels: self.format.channels.max(ChannelCount::new(2).unwrap()),
        }
    }

    pub(super) fn reopen(&self, path: &Path, memory: Option<AudioBytes>) -> Result<Pcm> {
        let input = Input {
            path: path.to_owned(), memory, ranges: self.guard.as_ref().map(|g| g.ranges.clone()),
        };
        let pcm = self.format.source(Vec::new(), self.clock.position(), move || input.decode())?;
        if let Some(guard) = &self.guard { let _ = pcm.clock.next.network.set(guard.ranges.failure.clone()); }
        Ok(pcm)
    }

    pub fn replace(&mut self, mut next: Playback) {
        if let Some(guard) = &self.guard { let _ = next.clock.next.network.set(guard.ranges.failure.clone()); }
        next.guard = self.guard.take();
        *self = next;
    }
}

// Each output has its own clock: a retiring decoder must not update its replacement.
#[derive(Default)]
pub(super) struct Clock {
    pub(super) repeat: super::repeat::Range,
    pub(super) next: super::gapless::Gate,
    pub(super) visualizer: super::visualizer::Tap,
    pub position: AtomicU64,
    requested: AtomicU64,
    pub seek_from: AtomicU64,
    pub seek_to: AtomicU64,
    // A fresh output buffer cannot contain samples from before this seek or resume.
    pub audible_from: AtomicU64,
    pub serial: AtomicU64,
    pub buffering: AtomicBool,
    pub failure: OnceLock<String>,
}

impl Clock {
    // No render callback is running while the exclusive device is released.
    // Keep the latest seek on the track so a replacement decoder also sees it.
    pub(super) fn request_seek(&self, time: Duration) {
        self.requested.store((time.as_nanos() as u64).saturating_add(1), Release);
    }

    pub(super) fn pending_seek(&self) -> Option<Duration> {
        self.requested.load(Acquire).checked_sub(1).map(Duration::from_nanos)
    }

    pub(super) fn finish_seek(&self, time: Duration, result: Result<(), SeekError>) {
        if let Err(error) = result {
            let _ = self.failure.set(format!("无法跳转播放进度：{error}"));
        }
        let _ = self.requested.compare_exchange(time.as_nanos() as u64 + 1, 0, Release, Relaxed);
    }

    pub(super) fn position(&self) -> Duration {
        self.pending_seek().unwrap_or_else(|| {
            let pos = if self.failure.get().is_some() { &self.seek_from } else { &self.position };
            Duration::from_nanos(pos.load(Relaxed))
        })
    }
}

#[derive(Clone)]
struct Format {
    channels: ChannelCount,
    rate: SampleRate,
    duration: Option<Duration>,
}

struct Packet {
    serial: u64,
    samples: Vec<f32>,
}

pub(super) struct Pcm {
    format: Format,
    pub clock: Arc<Clock>,
    free: mpsc::SyncSender<Packet>,
    ready: mpsc::Receiver<Packet>,
    packet: Packet,
    offset: usize,
    frame: u64,
    silence: usize,
}

impl Format {
    // Only the dedicated worker touches the decoder. Both queues share a fixed pool;
    // a paused device cannot cause an unbounded backlog of decoded Hi-Res samples.
    fn source(
        &self,
        initial: Vec<f32>,
        pos: Duration,
        open: impl FnOnce() -> Result<decoder::Decoded> + Send + 'static,
    ) -> Result<Pcm> {
        const SLOTS: usize = 16;
        let channels = self.channels.get() as usize;
        let count = (self.rate.get() as usize / 20).clamp(1, (32768 / channels).max(1)) * channels;
        let (free, requests) = mpsc::sync_channel::<Packet>(SLOTS);
        let (output, ready) = mpsc::sync_channel(SLOTS);
        let packet = |samples| Packet { serial: 0, samples };
        let clock = Arc::new(Clock {
            position: AtomicU64::new(pos.as_nanos() as u64),
            seek_from: AtomicU64::new(pos.as_nanos() as u64),
            seek_to: AtomicU64::new(pos.as_nanos() as u64),
            audible_from: AtomicU64::new(pos.as_nanos() as u64),
            buffering: AtomicBool::new(initial.is_empty()),
            ..Default::default()
        });
        let worker = clock.clone();
        for _ in 1..SLOTS {
            free.try_send(packet(Vec::with_capacity(count))).unwrap();
        }
        std::thread::Builder::new().name("music1-decode".into()).spawn(move || {
            let mut decoder = match open() {
                Ok(decoder) => decoder,
                Err(error) => {
                    let _ = worker.failure.set(format!("重新打开音频失败：{error}"));
                    return;
                }
            };
            // A reopened decoder must seek before fetching even the first packet.
            let mut serial = pos.is_zero().then_some(0);
            while let Ok(mut packet) = requests.recv() {
                // Slots are reusable buffers, not seek commands. A new click takes priority
                // over every queued slot, even when the previous seek is still buffering.
                packet.serial = worker.serial.load(Acquire);
                if serial != Some(packet.serial) {
                    let target = Duration::from_nanos(worker.seek_to.load(Relaxed));
                    match decoder.source.try_seek(target) {
                        Ok(()) => serial = Some(packet.serial),
                        Err(error) if packet.serial == worker.serial.load(Acquire) => {
                            let _ = worker.failure.set(format!("无法跳转播放进度：{error}"));
                            break;
                        }
                        Err(_) => {}
                    }
                }
                packet.samples.clear();
                if serial == Some(packet.serial) && packet.serial == worker.serial.load(Acquire) {
                    packet.samples.extend(decoder.source.by_ref().take(count));
                    if let Some(error) = decoder.failure.get() {
                        let _ = worker.failure.set(error.clone());
                        break;
                    }
                }
                if output.send(packet).is_err() {
                    break;
                }
            }
        })?;
        Ok(Pcm {
            format: self.clone(),
            clock,
            free,
            ready,
            packet: packet(if initial.is_empty() { Vec::with_capacity(count) } else { initial }),
            offset: 0,
            frame: (pos.as_secs_f64() * f64::from(self.rate.get())).round() as u64,
            silence: 0,
        })
    }
}

impl Iterator for Pcm {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.silence > 0 {
            self.silence -= 1;
            return Some(0.0);
        }
        let channels = self.format.channels.get() as usize;
        while self.offset == self.packet.samples.len() {
            let next = match self.ready.try_recv() {
                Ok(next) => next,
                Err(mpsc::TryRecvError::Disconnected) => return None,
                Err(mpsc::TryRecvError::Empty) => {
                    // Starvation is not EOF. Keep device callbacks running and the track clock still.
                    self.clock.buffering.store(true, Relaxed);
                    self.silence = (self.format.rate.get() as usize / 500).max(1) * channels - 1;
                    return Some(0.0);
                }
            };
            if next.serial != self.packet.serial {
                let _ = self.free.try_send(next);
                continue;
            }
            if next.samples.is_empty() {
                return None;
            }
            if self.clock.buffering.load(Relaxed) {
                self.clock.audible_from.store(self.clock.position.load(Relaxed), Relaxed);
                self.clock.buffering.store(false, Release);
            }
            let old = std::mem::replace(&mut self.packet, next);
            if old.samples.capacity() != 0 {
                let _ = self.free.try_send(old);
            }
            self.offset = 0;
        }
        let sample = self.packet.samples[self.offset];
        self.offset += 1;
        if self.offset == self.packet.samples.len() || self.offset % (256 * channels) == 0 {
            let frame = self.frame + (self.offset / channels) as u64;
            if self.offset == self.packet.samples.len() {
                self.frame = frame;
            }
            self.clock.position.store(
                frame.saturating_mul(1_000_000_000) / u64::from(self.format.rate.get()),
                Relaxed,
            );
        }
        Some(sample)
    }
}

impl Source for Pcm {
    fn current_span_len(&self) -> Option<usize> { None }
    fn sample_rate(&self) -> SampleRate { self.format.rate }
    fn channels(&self) -> ChannelCount { self.format.channels }
    fn total_duration(&self) -> Option<Duration> { self.format.duration }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        if !self.clock.buffering.swap(true, Relaxed) {
            self.clock.seek_from.store(self.clock.position.load(Relaxed), Relaxed);
        }
        self.clock.seek_to.store(pos.as_nanos() as u64, Relaxed);
        self.packet.serial = self.clock.serial.fetch_add(1, Release).wrapping_add(1);
        // Return a slot immediately, even while paused. Old packets are discarded by serial.
        if self.packet.samples.capacity() != 0 {
            let _ = self.free.try_send(Packet {
                serial: self.packet.serial,
                samples: std::mem::take(&mut self.packet.samples),
            });
        }
        self.offset = 0;
        self.silence = 0;
        self.frame = (pos.as_secs_f64() * f64::from(self.format.rate.get())).round() as u64;
        self.clock.position.store(pos.as_nanos() as u64, Relaxed);
        Ok(())
    }
}
