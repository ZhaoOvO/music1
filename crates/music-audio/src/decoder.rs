use super::{ape, AudioError, AudioInput, Result};
use karbon_audio::decoder::{open_audio_decoder_from, AudioDecoder, AudioPlanes, SampleFormat};
use karbon_audio::{resampler::ResamplerQuality, transcoder::DsdPcmDecoder};
use rodio::{source::SeekError, ChannelCount, Decoder, SampleRate, Source};
use std::io::{self, Read, Seek};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub(super) struct Decoded {
    pub source: Box<dyn Source + Send>,
    pub depth: Option<u8>,
    pub dsd_rate: Option<u32>,
    pub failure: Arc<OnceLock<String>>,
}

pub(super) fn decode(
    path: &Path,
    len: u64,
    open: impl Fn() -> io::Result<AudioInput>,
) -> Result<Decoded> {
    let mut input = open()?;
    let mut header = [0; 6];
    input.read_exact(&mut header)?;
    input.rewind()?;
    let failure = Arc::new(OnceLock::new());
    // Older APE uses a different bitstream, handled by the legacy Karbon decoder.
    let modern_ape = header.starts_with(b"MAC ") && u16::from_le_bytes([header[4], header[5]]) >= 3950;
    if modern_ape || (header.starts_with(b"ID3") && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ape"))) {
        let (source, depth) = ape::open(input, failure.clone())?;
        return Ok(Decoded { source: Box::new(source), depth: Some(depth), dsd_rate: None, failure });
    }
    // Keep the established decoder for ordinary music streams. Reopening must use the
    // same range gate, never a raw cursor on the sparse file being downloaded.
    let standard = |input| {
        Decoder::builder().with_data(input).with_byte_len(len).with_seekable(true).build()
            .map(|source| Decoded { source: Box::new(source), depth: None, dsd_rate: None, failure: failure.clone() })
    };
    let mpeg = header[0] == 0xff && header[1] & 0xe0 == 0xe0 && header[1] & 6 != 0;
    let common = matches!(&header[..4], b"fLaC" | b"RIFF" | b"FORM") || mpeg
        || (header.starts_with(b"ID3") && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3")));
    if common {
        if let Ok(decoded) = standard(input) {
            return Ok(decoded);
        }
        input = open()?;
    }
    let raw_surround = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["ac3", "eac3", "ec3", "dts", "dtshd"].iter().any(|s| e.eq_ignore_ascii_case(s))
    });
    match Extended::open(input, failure.clone(), raw_surround) {
        Ok(decoded) => Ok(decoded),
        Err(error) => {
            if !common {
                if let Ok(decoded) = standard(open()?) {
                    return Ok(decoded);
                }
            }
            Err(AudioError::Rejected(format!("音频解码失败：{error}")))
        }
    }
}

struct Extended {
    decoder: Box<dyn AudioDecoder>,
    rate: SampleRate,
    channels: ChannelCount,
    duration: Option<Duration>,
    samples: Vec<f32>,
    offset: usize,
    failure: Arc<OnceLock<String>>,
}

impl Extended {
    fn open(input: AudioInput, failure: Arc<OnceLock<String>>, raw_surround: bool) -> io::Result<Decoded> {
        let index = raw_surround && !matches!(input, AudioInput::Range(_));
        let mut decoder = open_audio_decoder_from(Box::new(input), Default::default())?;
        let native = decoder.spec();
        let dsd_rate = (native.format == SampleFormat::Dsd).then_some(native.sample_rate);
        let depth = match native.format {
            SampleFormat::Int { bits } => Some(bits),
            SampleFormat::Float => None,
            SampleFormat::Dsd => {
                let rate = if native.sample_rate % 44100 == 0 { 176400 } else { 192000 };
                decoder = Box::new(DsdPcmDecoder::with_quality(decoder, rate, ResamplerQuality::VeryHigh)?);
                Some(1)
            }
        };
        let spec = decoder.spec();
        let rate = SampleRate::new(spec.sample_rate).ok_or(io::ErrorKind::InvalidData)?;
        let channels = ChannelCount::new(spec.channels).ok_or(io::ErrorKind::InvalidData)?;
        let mut frames = decoder.estimated_total_frames();
        if frames.is_none() && index {
            // Raw surround streams have no duration field. Seeking past EOF indexes
            // frame headers without decoding PCM; never force a sparse stream to download.
            frames = Some(decoder.seek(u64::from(rate.get()) * u64::from(u32::MAX))?);
            decoder.seek(0)?;
        }
        let duration = frames.and_then(|n| {
            Duration::try_from_secs_f64(n as f64 / f64::from(rate.get())).ok()
        });
        let source = Self {
            decoder, rate, channels, duration, samples: Vec::new(), offset: 0, failure: failure.clone(),
        };
        Ok(Decoded { source: Box::new(source), depth, dsd_rate, failure })
    }

    fn refill(&mut self) -> io::Result<bool> {
        self.offset = 0;
        self.samples.clear();
        while let Some(block) = self.decoder.next_block()? {
            if block.frames == 0 {
                continue;
            }
            let channels = usize::from(self.channels.get());
            if block.spec.channels != self.channels.get() || block.spec.sample_rate != self.rate.get() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "曲目中途改变了音频格式"));
            }
            self.samples.resize(block.frames * channels, 0.0);
            match (block.planes, block.spec.format) {
                (AudioPlanes::Int(planes), SampleFormat::Int { bits: bits @ 1..=32 }) => {
                    let scale = 1.0 / (1u32 << (bits - 1)) as f32;
                    for (ch, plane) in planes.iter().enumerate() {
                        for (out, &sample) in self.samples[ch..].iter_mut().step_by(channels).zip(plane) {
                            *out = sample as f32 * scale;
                        }
                    }
                }
                (AudioPlanes::Float(planes), SampleFormat::Float) => {
                    for (ch, plane) in planes.iter().enumerate() {
                        for (out, &sample) in self.samples[ch..].iter_mut().step_by(channels).zip(plane) {
                            *out = sample;
                        }
                    }
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
            return Ok(true);
        }
        Ok(false)
    }
}

impl Iterator for Extended {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.offset == self.samples.len() {
            match self.refill() {
                Ok(true) => {}
                Ok(false) => return None,
                Err(error) => {
                    let _ = self.failure.set(format!("音频解码失败：{error}"));
                    return None;
                }
            }
        }
        let sample = self.samples[self.offset];
        self.offset += 1;
        Some(sample)
    }
}

impl Source for Extended {
    fn current_span_len(&self) -> Option<usize> { None }
    fn channels(&self) -> ChannelCount { self.channels }
    fn sample_rate(&self) -> SampleRate { self.rate }
    fn total_duration(&self) -> Option<Duration> { self.duration }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let frame = (pos.as_secs_f64() * f64::from(self.rate.get())).round() as u64;
        self.decoder.seek(frame).map_err(|e| SeekError::Other(Arc::new(e)))?;
        self.samples.clear();
        self.offset = 0;
        Ok(())
    }
}
