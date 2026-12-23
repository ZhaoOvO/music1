use lofty::{config::ParseOptions, file::TaggedFileExt, probe::Probe, tag::ItemKey};
use music_model::{GainStatus, Normalization};
use std::io::{Read, Seek};

fn decibels(text: &str) -> Option<f32> {
    let text = text.trim();
    let value = match text.get(text.len().saturating_sub(2)..) {
        Some(unit) if unit.eq_ignore_ascii_case("db") => text[..text.len() - 2].trim_end(),
        _ => text,
    };
    value.parse().ok().filter(|db| (-60.0..=24.0).contains(db))
}

fn tags(reader: impl Read + Seek, mode: Normalization) -> Option<(f32, f32)> {
    let (gain, peak) = match mode {
        Normalization::Track => (ItemKey::ReplayGainTrackGain, ItemKey::ReplayGainTrackPeak),
        Normalization::Album => (ItemKey::ReplayGainAlbumGain, ItemKey::ReplayGainAlbumPeak),
        _ => return None,
    };
    let options = ParseOptions::new().read_properties(false).read_cover_art(false);
    let file = Probe::new(reader).guess_file_type().ok()?.options(options).read().ok()?;
    file.tags().iter().find_map(|tag| {
        let db = tag.get_strings(&gain).find_map(decibels)?;
        // Without a matching peak, attenuation is safe but boosting isn't.
        let peak = tag.get_strings(&peak)
            .filter_map(|s| s.trim().parse::<f32>().ok())
            .find(|p| p.is_finite() && *p > 0.0)
            .unwrap_or(1.0);
        Some((db, peak))
    })
}

pub(super) fn replay(reader: Option<impl Read + Seek>, status: &mut GainStatus) -> f32 {
    let Some((db, peak)) = reader.and_then(|r| tags(r, status.mode)) else {
        status.missing = true;
        return 1.0;
    };
    let requested = 10.0_f32.powf(db / 20.0);
    let gain = requested.min(peak.recip());
    status.limited = gain < requested;
    gain
}
