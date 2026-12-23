use super::{AudioEngine, AudioError, Result};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

// Publish both endpoints in one operation; the callback must never see a torn range.
#[derive(Default)]
pub(super) struct Range(AtomicU64);

impl Range {
    pub(super) fn store(&self, range: Option<[f64; 2]>) {
        self.0.store(range.map_or(0, |[a, b]| {
            ((a * 1000.).round() as u64) << 32 | (b * 1000.).round() as u64
        }), Relaxed);
    }

    #[inline]
    pub(super) fn frames(&self, rate: u32) -> Option<(Duration, u64)> {
        let points = self.0.load(Relaxed);
        if points == 0 { return None; }
        let end = (points & 0xffff_ffff) * u64::from(rate);
        Some((Duration::from_millis(points >> 32), end.div_ceil(1000)))
    }
}

impl AudioEngine {
    pub fn set_loop_range(&self, key: &str, range: Option<[f64; 2]>) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        st.reset_transition();
        let status = &st.status;
        if status.loading || st.sink.as_ref().is_none_or(|s| s.empty()) || status.current_track.as_ref().is_none_or(|t| t.key() != key) {
            return Err(AudioError::Rejected("歌曲已切换或尚未就绪，请重新选择片段".into()));
        }
        if let Some([a, b]) = range {
            if !a.is_finite() || !b.is_finite() || a < 0. || b > status.duration_sec || b * 1000. > u32::MAX as f64 || b - a < 0.25 {
                return Err(AudioError::Rejected("请在歌曲范围内选择至少 0.25 秒的片段，B 点必须在 A 点之后".into()));
            }
            if matches!(st.sleep, Some(super::SleepTimer::EndOfTrack)) {
                return Err(AudioError::Rejected("请先取消「播完本首暂停」".into()));
            }
        }
        st.status.loop_range = range;
        if let Some(clock) = st.clock() {
            clock.repeat.store(range);
            if let Some([a, _]) = range { clock.request_seek(Duration::from_secs_f64(a)); }
        }
        st.changed();
        Ok(())
    }
}
