use super::{progressive, AudioEngine, AudioError, PlaybackFile, Result};
use std::sync::Mutex;
use std::time::Duration;

impl AudioEngine {
    // Blocking worker only. Never share a sparse reader: a failed read would also
    // signal the live decoder. The cache publisher clears temporary after verification.
    pub fn estimate_vocal_timing(&self, key: &str, lines_ms: &[i32]) -> Result<(i32, Vec<i32>, usize)> {
        static ANALYSIS: Mutex<()> = Mutex::new(());
        let reject = |s: &str| AudioError::Rejected(s.into());
        let _guard = ANALYSIS.try_lock().map_err(|_| reject("正在分析人声，请稍后重试"))?;
        let (file, generation, local, duration) = {
            let mut st = self.state.lock().unwrap();
            st.promote();
            if st.status.loading || st.status.current_track.as_ref().is_none_or(|t| t.key() != key) {
                return Err(reject("歌曲已切换，请重新分析"));
            }
            let current = st.file.as_ref().filter(|file| !file.temporary)
                .ok_or_else(|| reject("请先播放本地歌曲，或等歌曲完整缓存后再试"))?;
            let mut copy = PlaybackFile::existing(current.path.clone());
            copy.memory = current.memory.clone();
            (copy, st.active_generation, st.status.active_source.as_deref() == Some("local"), st.status.duration_sec)
        };
        if local && !self.storage.is_local_indexed(&file.path.to_string_lossy())? {
            return Err(reject("请先将这首歌加入本地曲库"));
        }
        let mut decoded = progressive::Input::from_file(&file).decode()?;
        let rate = decoded.source.sample_rate().get();
        let channels = usize::from(decoded.source.channels().get());
        if !(8_000..=384_000).contains(&rate) || channels > 8 {
            return Err(reject("当前音频格式不支持人声分析"));
        }
        let check_track = || {
            let mut st = self.state.lock().unwrap();
            st.promote();
            if st.active_generation != generation || st.file.is_none() || st.status.loading {
                return Err(reject("歌曲已切换，请重新分析"));
            }
            Ok(())
        };
        let mut tested = 0;
        let mut hits = Vec::new();
        let mut previous = -2000;
        let mut frames = Vec::with_capacity(230);
        for &line in lines_ms.iter().take(128) {
            if !(0..=600_000).contains(&line) || line < previous + 1600 { continue; }
            if tested == 18 || (duration > 0.0 && f64::from(line) > duration * 1000.0 + 1500.0) { break; }
            check_track()?;
            previous = line;
            tested += 1;
            let start = (line - 1760).max(0);
            decoded.source.try_seek(Duration::from_millis(start as u64))
                .map_err(|e| reject(&format!("无法定位音频片段：{e}")))?;
            features(decoded.source.as_mut(), rate, channels, &mut frames);
            if let Some(error) = decoded.failure.get() { return Err(reject(error)); }
            if let Some(onset) = onset(&frames, line - start) {
                hits.push((line, start + onset));
            }
        }
        check_track()?;
        let (advance, matched) = consensus(&hits, tested)
            .ok_or_else(|| reject("没有找到足够一致的人声起点。伴奏较强或歌词版本不符时，请手动校时。"))?;
        Ok((advance, matched, tested))
    }
}

const HOP: usize = 128;
const STEP_MS: i32 = 16;

#[derive(Default, Clone, Copy)]
struct Frame {
    energy: f32,
    pitch: usize,
    brightness: f32,
}

// Downmix and decimate into overlapping 32 ms windows at 8 kHz. Use the center
// channel on surround recordings and the common (mid) signal on stereo ones.
fn features(samples: &mut dyn Iterator<Item = f32>, rate: u32, channels: usize, out: &mut Vec<Frame>) {
    out.clear();
    let mut window = [0.0; HOP * 2];
    let mut phase = 0;
    let mut last = 0.0;
    for hop in 0..225 {
        window.copy_within(HOP.., 0);
        for x in &mut window[HOP..] {
            phase += rate;
            let n = phase / 8000;
            phase %= 8000;
            let mut sum = 0.0;
            for _ in 0..n {
                for c in 0..channels {
                    let Some(sample) = samples.next() else { return };
                    if channels <= 2 || c == 2 { sum += sample; }
                }
            }
            let mid = sum / (n as f32 * if channels == 2 { 2.0 } else { 1.0 });
            // Speech pre-emphasis attenuates bass and exposes the vowel harmonics.
            *x = mid - 0.93 * last;
            last = mid;
        }
        if hop > 0 { out.push(voicing(&window)); }
    }
}

fn voicing(x: &[f32; HOP * 2]) -> Frame {
    let mut energy = 0.0;
    let mut change = 0.0;
    for pair in x.windows(2) {
        energy += pair[1] * pair[1];
        change += (pair[1] - pair[0]).powi(2);
    }
    let brightness = change / energy;
    if energy < 0.0001 || !(0.07..1.95).contains(&brightness) { return Frame::default(); }

    // A single pitched instrument or test tone also has high autocorrelation.
    // A sinusoid obeys x[n+2] + x[n] = 2 cos(w) x[n+1]; reject narrow spectra.
    let residual: f32 = x.windows(3).map(|s| (s[2] + s[0] - (2.0 - brightness) * s[1]).powi(2)).sum();
    if residual < 0.018 * energy { return Frame::default(); }
    let mut best = 0.45;
    let mut pitch = 0;
    for lag in 14..=88 { // 91–571 Hz
        let mut product = 0.0;
        let mut power = 0.0;
        for i in (88..x.len()).step_by(2) {
            product += x[i] * x[i - lag];
            power += x[i] * x[i] + x[i - lag] * x[i - lag];
        }
        let corr = 2.0 * product / power;
        if corr > best + 0.025 {
            best = corr;
            pitch = lag;
        }
    }
    Frame { energy: if pitch == 0 { 0.0 } else { energy * best * best }, pitch, brightness }
}

fn onset(frames: &[Frame], target: i32) -> Option<i32> {
    let mut best = 0.0;
    let mut at = None;
    for (i, span) in frames.windows(16).enumerate() {
        let ms = (i as i32 + 7) * STEP_MS;
        if (target - ms).abs() > 1500 { continue; }
        let (before, after) = span.split_at(6);
        let first = after[0];
        if first.pitch == 0 { continue; }
        let mut count = 0;
        let mut energy = 0.0;
        let mut variation = 0.0f32;
        for f in after {
            if f.pitch.abs_diff(first.pitch) > first.pitch / 4 { continue; }
            count += 1;
            energy += f.energy;
            variation = variation.max((f.brightness - first.brightness).abs());
        }
        // Require a sustained voiced rise with a changing spectral envelope, not
        // a drum hit, fixed chord or continuous note passing a lyric timestamp.
        if count < 6 || variation < 0.04 { continue; }
        let baseline = before.iter().map(|f| f.energy).sum::<f32>() / 6.0;
        let level = energy / 10.0;
        if level < 1.8 * baseline || first.energy < level * 0.08 { continue; }
        let score = (level - baseline) * (count as f32) / (1.0 + (target - ms).abs() as f32 / 1500.0);
        if score > best {
            best = score;
            at = Some(ms);
        }
    }
    at
}

// Positive advance shows a lyric earlier, so subtract audio time from lyric time.
fn consensus(hits: &[(i32, i32)], tested: usize) -> Option<(i32, Vec<i32>)> {
    let mut offsets: Vec<_> = hits.iter().map(|(line, audio)| line - audio).collect();
    offsets.sort_unstable();
    let center = *offsets.get(offsets.len() / 2)?;
    offsets.retain(|d| d.abs_diff(center) <= 140);
    if offsets.len() < 3 || offsets.len() * 2 <= hits.len() || offsets.len() * 4 < tested { return None; }
    let matched = hits.iter().filter_map(|&(line, audio)| ((line - audio).abs_diff(center) <= 140).then_some(line)).collect();
    Some((offsets[offsets.len() / 2], matched))
}
