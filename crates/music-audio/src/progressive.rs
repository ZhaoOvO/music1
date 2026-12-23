use super::{properties, AudioError, Prepared, Result, GIB};
use lofty::probe::Probe;
use music_model::{Quality, StreamSource};
use reqwest::{header, Client, RequestBuilder, Response, StatusCode};
use rodio::{source::SeekError, ChannelCount, Decoder, SampleRate, Source};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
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
    failure: OnceLock<String>,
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
            failure: OnceLock::new(),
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
struct Reader {
    ranges: Arc<Ranges>,
    file: File,
    pos: u64,
    probe: bool,
}

impl Reader {
    fn open(path: &Path, ranges: &Arc<Ranges>, probe: bool) -> io::Result<Self> {
        Ok(Self { ranges: ranges.clone(), file: File::open(path)?, pos: 0, probe })
    }

    fn decoder(path: &Path, ranges: &Arc<Ranges>) -> Result<Decoder<Self>> {
        Decoder::builder()
            .with_data(Self::open(path, ranges, false)?)
            .with_byte_len(ranges.len)
            .with_seekable(true)
            .build()
            .map_err(|e| AudioError::Rejected(format!("音频解码失败: {e}")))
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
            #[cfg(test)]
            self.ranges.changed.notify_all();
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
        normalize: bool,
    ) -> Result<(Playback, Prepared, JoinHandle<Result<()>>)> {
        let ranges = self.guard.ranges.clone();
        let path = path.to_owned();
        let (format, clock, audio) = tokio::task::spawn_blocking(move || {
            let mut decoder = Reader::decoder(&path, &ranges)?;
            let probe = Probe::new(BufReader::new(Reader::open(&path, &ranges, true)?));
            let status = properties(&path, &decoder, Some(quality), Some(probe), Some(ranges.len));
            let format = Format {
                channels: decoder.channels(),
                rate: decoder.sample_rate(),
                duration: decoder.total_duration(),
            };
            // Reuse the first decoded samples for normalization rather than forcing a seek at startup.
            let channels = usize::from(format.channels.get());
            let frames = (format.rate.get() as usize / 2).clamp(1, 65536 / channels);
            let count = frames * channels;
            let mut samples = Vec::with_capacity(count);
            samples.extend(decoder.by_ref().take(count));
            if samples.is_empty() {
                return Err(AudioError::Rejected("音频内容为空".into()));
            }
            let gain = if normalize { super::sample_gain(samples.iter().copied()) } else { 1.0 };
            let pcm = format.source(samples, Duration::ZERO, move || Ok(decoder))?;
            let clock = pcm.clock.clone();
            Ok::<_, AudioError>((format, clock, Prepared { decoder: Box::new(pcm), gain, status }))
        }).await.map_err(io::Error::other)??;
        Ok((Playback { guard: self.guard, format, clock }, audio, self.task))
    }
}

pub(super) struct Playback {
    guard: Guard,
    format: Format,
    pub clock: Arc<Clock>,
}

impl Playback {
    pub(super) fn failure(&self) -> Option<&String> {
        self.guard.ranges.failure.get().or_else(|| self.clock.failure.get())
    }

    pub(super) fn reopen(&self, path: &Path) -> Result<Pcm> {
        let path = path.to_owned();
        let ranges = self.guard.ranges.clone();
        self.format.source(Vec::new(), self.clock.position(), move || Reader::decoder(&path, &ranges))
    }
}

// Each output has its own clock: a retiring decoder must not update its replacement.
#[derive(Default)]
pub(super) struct Clock {
    position: AtomicU64,
    seek_from: AtomicU64,
    pub buffering: AtomicBool,
    failure: OnceLock<String>,
}

impl Clock {
    pub(super) fn position(&self) -> Duration {
        let pos = if self.failure.get().is_some() { &self.seek_from } else { &self.position };
        Duration::from_nanos(pos.load(Relaxed))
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
    seek: Duration,
    samples: Vec<f32>,
}

pub(super) struct Pcm {
    format: Format,
    pub clock: Arc<Clock>,
    free: mpsc::SyncSender<Packet>,
    ready: mpsc::Receiver<Packet>,
    serial: Arc<AtomicU64>,
    packet: Packet,
    offset: usize,
    frame: u64,
    silence: usize,
}

impl Format {
    // Only the dedicated worker touches the decoder. Both queues share a fixed pool;
    // a paused device cannot cause an unbounded backlog of decoded Hi-Res samples.
    fn source<S: Source>(
        &self,
        initial: Vec<f32>,
        pos: Duration,
        open: impl FnOnce() -> Result<S> + Send + 'static,
    ) -> Result<Pcm> {
        const SLOTS: usize = 16;
        let channels = self.channels.get() as usize;
        let count = (self.rate.get() as usize / 20).clamp(1, (32768 / channels).max(1)) * channels;
        let (free, requests) = mpsc::sync_channel::<Packet>(SLOTS);
        let (output, ready) = mpsc::sync_channel(SLOTS);
        let serial = Arc::new(AtomicU64::new(0));
        let latest = serial.clone();
        let packet = |samples| Packet { serial: 0, seek: pos, samples };
        let clock = Arc::new(Clock {
            position: AtomicU64::new(pos.as_nanos() as u64),
            seek_from: AtomicU64::new(pos.as_nanos() as u64),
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
                packet.samples.clear();
                if packet.serial == latest.load(Relaxed) {
                    if serial != Some(packet.serial) {
                        match decoder.try_seek(packet.seek) {
                            Ok(()) => serial = Some(packet.serial),
                            Err(error) if packet.serial == latest.load(Relaxed) => {
                                let _ = worker.failure.set(format!("无法跳转播放进度：{error}"));
                                break;
                            }
                            Err(_) => {}
                        }
                    }
                    if serial == Some(packet.serial) {
                        packet.samples.extend(decoder.by_ref().take(count));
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
            serial,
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
                let _ = self.free.try_send(Packet { serial: self.packet.serial, seek: self.packet.seek, ..next });
                continue;
            }
            if next.samples.is_empty() {
                return None;
            }
            self.clock.buffering.store(false, Relaxed);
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
        self.clock.seek_from.store(self.clock.position.load(Relaxed), Relaxed);
        self.packet.seek = pos;
        self.packet.serial = self.serial.fetch_add(1, Relaxed).wrapping_add(1);
        // Return a slot immediately, even while paused. Old packets are discarded by serial.
        if self.packet.samples.capacity() != 0 {
            let _ = self.free.try_send(Packet {
                serial: self.packet.serial,
                seek: pos,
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

#[cfg(test)]
mod tests;
