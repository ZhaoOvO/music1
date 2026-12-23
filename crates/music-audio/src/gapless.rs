use super::*;
use progressive::Clock;
use std::sync::atomic::{AtomicBool, Ordering::Release};
use tokio::sync::{oneshot, Notify};

type Mixed = effects::Equalizer<rodio::source::Amplify<progressive::Pcm>>;

enum Ready {
    Mixed(Box<Mixed>),
    #[cfg(windows)]
    Direct(Arc<direct::Track>),
}

struct Transfer {
    source: Ready,
    clock: Arc<Clock>,
    wake: Arc<Notify>,
}

// The callback only visits this slot at EOF. Never wait for the queue, disk or IPC here.
#[derive(Default)]
pub(super) struct Gate {
    slot: Mutex<Option<Transfer>>,
    claimed: AtomicBool,
    pub(super) network: std::sync::OnceLock<Arc<std::sync::OnceLock<String>>>,
}

impl Gate {
    fn failed(&self) -> bool { self.network.get().is_some_and(|err| err.get().is_some()) }
    fn take(&self) -> Option<Ready> {
        let mut slot = self.slot.try_lock().ok()?;
        if self.failed() || slot.as_ref()?.clock.failure.get().is_some() || slot.as_ref()?.clock.next.failed() { return None; }
        let next = slot.take()?;
        #[cfg(windows)]
        if let Ready::Direct(track) = &next.source {
            track.paused.store(false, Release);
        }
        self.claimed.store(true, Release);
        next.wake.notify_one();
        Some(next.source)
    }

    #[cfg(windows)]
    pub(super) fn direct(&self) -> Option<Arc<direct::Track>> {
        match self.take()? {
            Ready::Direct(track) => Some(track),
            _ => None,
        }
    }
}

pub(super) fn chain(first: Mixed, mut clock: Arc<Clock>) -> impl Source + Send {
    let mut first = Some(first);
    rodio::source::from_iter(std::iter::from_fn(move || {
        if first.is_some() { return first.take(); }
        if clock.failure.get().is_some() || clock.pending_seek().is_some() { return None; }
        let Ready::Mixed(next) = clock.next.take()? else { return None };
        clock = next.clock.clone();
        Some(*next)
    }))
}

struct Publication {
    entry: CachedEntry,
    complete: Option<tokio::task::JoinHandle<Result<()>>>,
    limit: u64,
}

struct Upcoming {
    index: usize,
    file: PlaybackFile,
    status: PlayerStatus,
    gain: f32,
    sink: Option<Arc<Sink>>,
    publication: Option<Publication>,
}

#[derive(Default)]
pub(super) struct Transition {
    token: u64,
    cancel: Option<oneshot::Sender<()>>,
    queued: Option<Box<Upcoming>>,
    promoted: Option<(u64, Track, Option<Publication>)>,
}

impl SharedState {
    pub(super) fn clock(&self) -> Option<&Arc<Clock>> {
        Some(&self.file.as_ref()?.progressive.as_ref()?.clock)
    }

    pub(super) fn reset_transition(&mut self) {
        if let Some(clock) = self.clock().filter(|_| self.transition.queued.is_some()) {
            clock.next.slot.lock().unwrap().take();
            self.promote();
        }
        self.transition.cancel = None;
        self.transition.queued = None;
        self.transition.token = self.transition.token.wrapping_add(1);
        if let Some(clock) = self.clock() { clock.repeat.store(self.status.loop_range); }
    }

    pub(super) fn promote(&mut self) {
        if self.transition.queued.is_none() || !self.clock().is_some_and(|c| c.next.claimed.load(Acquire)) { return; }
        let Upcoming { index, file, mut status, gain, sink, publication } = *self.transition.queued.take().unwrap();
        self.transition.cancel = None;
        self.generation = self.generation.wrapping_add(1);
        self.active_generation = self.generation;
        self.transition.promoted = Some((self.generation, status.current_track.as_ref().unwrap().clone(), publication));
        status.playing = self.status.playing;
        status.volume = self.status.volume;
        status.play_mode = self.status.play_mode;
        status.queue = std::mem::take(&mut self.status.queue);
        status.queue_index = index;
        status.output = std::mem::take(&mut self.status.output);
        status.direct = self.status.direct;
        if let Some(sink) = sink {
            sink.set_volume(status.volume);
            if !status.playing { sink.pause(); }
            self.sink = Some(sink);
        }
        self.file = Some(file);
        self.gain = gain;
        self.status = status;
        self.changed();
    }

    pub(super) fn sync_queued_mute(&mut self) {
        if let Some(sink) = self.transition.queued.as_ref().and_then(|next| next.sink.as_ref()) {
            sink.set_volume(self.status.volume);
        }
    }

    pub(super) fn upcoming_path(&self) -> Option<&Path> {
        self.transition.queued.as_ref().map(|n| n.file.path.as_path())
    }
}

pub struct Preload {
    pub track: Track,
    generation: u64,
    token: u64,
    index: usize,
    normalize: Normalization,
    direct: output::DirectOptions,
    memory: bool,
}

impl AudioEngine {
    pub fn set_gapless(&self, enabled: bool) {
        let mut st = self.state.lock().unwrap();
        if st.gapless != enabled {
            st.gapless = enabled;
            st.reset_transition();
        }
    }

    pub async fn next_started(&self) -> Option<(u64, Track)> {
        self.wake.notified().await;
        let (id, track, publication) = {
            let mut st = self.state.lock().unwrap();
            st.promote();
            st.transition.promoted.take()?
        };
        if let Some(publication) = publication {
            self.cache_when_ready(id, publication.entry, publication.complete, publication.limit);
        }
        Some((id, track))
    }

    pub fn plan_next(&self) -> Option<(Preload, oneshot::Receiver<()>)> {
        let mut st = self.state.lock().unwrap();
        st.promote();
        let status = &st.status;
        if !st.gapless || st.transition.cancel.is_some() || (!status.direct && st.effects.fading()) || !status.playing || status.loading
            || status.output.using_fallback
            || status.loop_range.is_some() || matches!(st.sleep, Some(SleepTimer::EndOfTrack))
            || status.duration_sec <= 0.0 || status.duration_sec - st.position() > 15.0 { return None; }
        let (index, track) = st.target(if status.play_mode == PlayMode::Single { 0 } else { 1 })?;
        let (cancel, cancelled) = oneshot::channel();
        st.transition.cancel = Some(cancel);
        st.transition.token = st.transition.token.wrapping_add(1);
        Some((Preload { track, generation: st.generation, token: st.transition.token, index, normalize: st.normalize,
            direct: st.direct.clone(), memory: st.memory_playback }, cancelled))
    }

    pub async fn preload_file(&self, plan: &Preload, provider: &Track) -> Result<bool> {
        let path;
        let source;
        if provider.source == "local" {
            path = PathBuf::from(provider.extra.get("path").unwrap_or(&provider.id));
            source = "local".to_owned();
        } else {
            let Some(entry) = self.storage.get_offline_cache(&provider.key())? else { return Ok(false) };
            if !self.owned_audio_file(&entry) { return Ok(false); }
            path = entry.file_path.into();
            source = entry.track.extra.get("cached_source").unwrap_or(&provider.source).clone();
        }
        let file = PlaybackFile::existing(path);
        let (file, audio) = plan.decode(file, None).await?;
        self.enqueue(plan, file, audio, source, None)
    }

    pub async fn preload_stream(&self, plan: &Preload, stream: &StreamSource, limit: u64) -> Result<bool> {
        let (mut file, entry, transfer) = self.stage_stream(None, &plan.track, stream, true).await?;
        let (file, audio, complete) = if let Some(transfer) = transfer {
            let (playback, audio, complete) = transfer.prepare(&file.path, stream.quality, plan.normalize, plan.direct.clone()).await?;
            file.progressive = Some(playback);
            (file, audio, Some(complete))
        } else {
            let (file, audio) = plan.decode(file, Some(stream.quality)).await?;
            (file, audio, None)
        };
        self.enqueue(plan, file, audio, stream.resolved_from.clone(), stream.cacheable.then_some(Publication { entry, complete, limit }))
    }

    fn enqueue(&self, plan: &Preload, file: PlaybackFile, audio: Prepared, source: String, publication: Option<Publication>) -> Result<bool> {
        let Prepared { decoder, gain, mut status } = audio;
        if source != "local" { check_duration(&plan.track, status.duration_sec)?; }
        status.current_track = Some(plan.track.clone());
        status.active_source = Some(source);
        status.cached_offline = !file.temporary;
        let mut st = self.state.lock().unwrap();
        if st.generation != plan.generation || st.transition.token != plan.token || st.status.loading
            || st.transition.cancel.is_none() || st.transition.queued.is_some() { return Ok(false); }
        let Some(clock) = st.clock() else { return Ok(false) };
        if file.progressive.as_ref().is_some_and(|p| p.failure().is_some()) { return Ok(false); }
        let (source, sink) = match (st.sink.as_deref(), decoder) {
            (Some(Sink::Mixed(player)), SourceData::Mixed(pcm)) if !player.empty()
                && status.decoded_rate_hz == st.status.decoded_rate_hz && status.channels == st.status.channels => {
                let next = effects::Equalizer::new(pcm.amplify(gain), st.effects.clone(), status.duration_sec,
                    file.progressive.as_ref().unwrap().clock.clone());
                (Ready::Mixed(Box::new(next)), None)
            }
            #[cfg(windows)]
            (Some(Sink::Direct(current)), SourceData::Direct(next)) if current.spec == next.spec => {
                let sink = Arc::new(Sink::Direct(next.clone()));
                sink.set_volume(st.status.volume);
                (Ready::Direct(next), Some(sink))
            }
            // Reopening a different hardware format must use the ordinary playback route.
            _ => return Ok(false),
        };
        *clock.next.slot.lock().unwrap() = Some(Transfer {
            source, clock: file.progressive.as_ref().unwrap().clock.clone(), wake: self.wake.clone(),
        });
        st.transition.queued = Some(Box::new(Upcoming { index: plan.index, file, status, gain, sink, publication }));
        Ok(true)
    }
}

impl Preload {
    async fn decode(&self, mut file: PlaybackFile, hint: Option<Quality>) -> Result<(PlaybackFile, Prepared)> {
        let (normalize, direct, memory) = (self.normalize, self.direct.clone(), self.memory);
        tokio::task::spawn_blocking(move || {
            if memory && !file.temporary { file.preload(MEMORY_PLAYBACK_LIMIT)?; }
            let (playback, audio) = progressive::Input::from_file(&file).prepare(hint, normalize, &direct)?;
            file.progressive = Some(playback);
            Ok((file, audio))
        }).await.map_err(io::Error::other)?
    }
}
