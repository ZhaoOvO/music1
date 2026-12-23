use std::io::{Seek, SeekFrom};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use oxideav_ape::{ApeDemuxer, FrameworkDecoder, StreamHeader};
use oxideav_core::{Decoder, DecoderLimits, Demuxer, Error, Frame};
use rodio::{source::SeekError, ChannelCount, SampleRate, Source};

use super::{AudioError, AudioInput, Result};

const MAX_FRAME_PCM_BYTES: u64 = 16 * 1024 * 1024;
const FLOAT_PCM_FLAG: u16 = 1 << 12;

pub(super) fn open(
    mut input: AudioInput,
    failure: Arc<OnceLock<String>>,
) -> Result<(impl Source + Send + 'static, u8)> {
    let length = input.seek(SeekFrom::End(0))?;
    let demuxer = ApeDemuxer::open(Box::new(input)).map_err(rejected)?;
    let info = demuxer.info();
    if !(3950..=3990).contains(&info.version) {
        return Err(rejected(format_args!("不支持的 APE 版本：{}", info.version)));
    }
    if info.format_flags.has(FLOAT_PCM_FLAG) {
        return Err(rejected("不支持 APE 浮点采样格式"));
    }
    if info.audio_data_end() > length || info.total_blocks() == 0 {
        return Err(rejected("音频数据截断或为空"));
    }
    let largest_frame = if info.total_frames == 1 {
        info.final_frame_blocks
    } else {
        info.blocks_per_frame
    };
    if u64::from(largest_frame) * u64::from(info.block_align()) > MAX_FRAME_PCM_BYTES {
        return Err(rejected("APE 帧超出解码大小限制"));
    }
    let bits = info.bits_per_sample as u8;
    let rate = u64::from(info.sample_rate);
    let blocks = info.total_blocks();
    let duration = Duration::new(blocks / rate, (blocks % rate * 1_000_000_000 / rate) as u32);
    let mut source = Ape {
        decoder: FrameworkDecoder::for_frames(StreamHeader::from_info(info)).with_limits(
            DecoderLimits::default().with_max_alloc_bytes_per_frame(MAX_FRAME_PCM_BYTES),
        ),
        channels: ChannelCount::new(info.channels).unwrap(),
        rate: SampleRate::new(info.sample_rate).unwrap(),
        width: usize::from(info.bytes_per_sample()),
        duration,
        demuxer,
        failure,
        pcm: Vec::new(),
        offset: 0,
        exhausted: false,
    };
    // Validate the first compressed frame before successfully opening the track.
    if !source.load_frame().map_err(rejected)? {
        return Err(rejected("音频数据为空"));
    }
    Ok((source, bits))
}

fn rejected(error: impl std::fmt::Display) -> AudioError {
    AudioError::Rejected(format!("APE 解码失败：{error}"))
}

struct Ape {
    demuxer: ApeDemuxer,
    decoder: FrameworkDecoder,
    channels: ChannelCount,
    rate: SampleRate,
    width: usize,
    duration: Duration,
    failure: Arc<OnceLock<String>>,
    pcm: Vec<u8>,
    offset: usize,
    exhausted: bool,
}

impl Ape {
    fn load_frame(&mut self) -> oxideav_core::Result<bool> {
        self.pcm = Vec::new();
        self.offset = 0;
        let packet = match self.demuxer.next_packet() {
            Ok(packet) => packet,
            Err(Error::Eof) => return Ok(false),
            Err(error) => return Err(error),
        };
        self.decoder.send_packet(&packet)?;
        drop(packet);
        match self.decoder.receive_frame()? {
            Frame::Audio(frame) => self.pcm = frame.data.into_iter().next().unwrap(),
            _ => unreachable!("APE only produces PCM audio"),
        }
        Ok(!self.pcm.is_empty())
    }

    fn seek(&mut self, pos: Duration) -> oxideav_core::Result<()> {
        self.exhausted = true;
        if pos >= self.duration {
            self.pcm = Vec::new();
            return Ok(());
        }
        let ns = pos.as_nanos() * u128::from(self.rate.get());
        let target = (ns / 1_000_000_000) as i64;
        let start = self.demuxer.seek_to(0, target)?;
        self.decoder.reset()?;
        self.load_frame()?;
        self.offset = (target - start) as usize * usize::from(self.channels.get()) * self.width;
        self.exhausted = false;
        Ok(())
    }
}

impl Iterator for Ape {
    type Item = rodio::Sample;

    fn next(&mut self) -> Option<Self::Item> {
        if self.exhausted {
            return None;
        }
        if self.offset == self.pcm.len() {
            match self.load_frame() {
                Ok(true) => {}
                Ok(false) => {
                    self.exhausted = true;
                    return None;
                }
                Err(error) => {
                    self.exhausted = true;
                    let _ = self.failure.set(rejected(error).to_string());
                    return None;
                }
            }
        }
        let bytes = &self.pcm[self.offset..self.offset + self.width];
        self.offset += self.width;
        // Align signed integer PCM to i32's high bits; 8-bit PCM is unsigned.
        let sample = match *bytes {
            [a] => i32::from(a ^ 0x80) << 24,
            [a, b] => i32::from_le_bytes([0, 0, a, b]),
            [a, b, c] => i32::from_le_bytes([0, a, b, c]),
            [a, b, c, d] => i32::from_le_bytes([a, b, c, d]),
            _ => unreachable!("APE sample width was validated by the demuxer"),
        };
        Some(sample as rodio::Sample * (1.0 / 2_147_483_648.0))
    }
}

impl Source for Ape {
    fn current_span_len(&self) -> Option<usize> {
        self.exhausted.then_some(0)
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(self.duration)
    }

    fn try_seek(&mut self, pos: Duration) -> std::result::Result<(), SeekError> {
        self.seek(pos)
            .map_err(|error| SeekError::Other(Arc::new(rejected(error))))
    }
}
