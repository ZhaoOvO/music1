use super::*;
use music_audio::Preload;
use probe::Probe;

impl Aggregator {
    // An unsuccessful speculative lookup must not interrupt playback or pin a download.
    // The normal resolver still owns exhaustive matching, fallback and user-facing errors.
    pub fn preload_next(&self) {
        let Some((plan, cancelled)) = self.audio.plan_next() else { return };
        let agg = self.clone();
        tokio::spawn(async move {
            let request = Box::pin(agg.prepare_next(&plan));
            let _ = futures_util::future::select(cancelled, request).await;
        });
    }

    async fn prepare_next(&self, plan: &Preload) -> Result<()> {
        let track = &plan.track;
        if web_only(track) { return Ok(()); }
        let cfg = self.storage.get_config()?;
        let bound = self.storage.get_binding(&track.key())?;
        let alternatives = self.queue_sources.lock().unwrap().get(&track.key()).cloned().unwrap_or_default();
        let mut known = playback::known_sources(track, None, bound.as_ref(), &alternatives);
        known.sort_by_key(|t| priority(&cfg, &t.source));
        let online = known.iter().copied().find(|t| t.source != "local" && !catalog_only(&t.source));
        let online_first = cfg.online_first && track.source != "local";
        if !online_first || online.is_none() {
            for candidate in std::iter::once(track).chain(known.iter().copied().filter(|t| t.id != track.id || t.source != track.source)) {
                if self.audio.preload_file(plan, candidate).await? { return Ok(()); }
            }
        }
        if let Some(candidate) = online {
            if let Ok(stream) = self.prepare(candidate, &cfg, false, &mut Probe::default()).await {
                self.audio.preload_stream(plan, &stream, cfg.max_cache_gb).await?;
            }
        }
        Ok(())
    }
}
