use super::*;
use crate::{AudioEngine, PlaybackFile, Storage, Track};
use std::future::Future;
use tokio::io::{AsyncBufReadExt, BufReader as NetReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), test).await.unwrap() });
}

async fn fixture() -> (TcpListener, StreamSource) {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stream = StreamSource {
        url: format!("http://{}/track", server.local_addr().unwrap()),
        backup_urls: Vec::new(),
        headers: [("X-Media".into(), "test".into()), ("Range".into(), "bytes=4-".into())].into(),
        quality: Quality::HiRes,
        ext: "wav".into(),
        resolved_from: "alist".into(),
        aes_key_hex: None,
        cacheable: true,
    };
    (server, stream)
}

async fn accept(server: &TcpListener, expected: Option<(u64, u64)>) -> TcpStream {
    let mut reader = NetReader::new(server.accept().await.unwrap().0);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
    }
    let headers = headers.to_ascii_lowercase();
    assert!(headers.contains("x-media: test\r\n"));
    assert!(headers.contains("accept-encoding: identity\r\n"));
    assert_eq!(headers.lines().filter(|s| s.starts_with("range:")).count(), usize::from(expected.is_some()));
    if let Some((start, end)) = expected {
        assert!(headers.contains(&format!("range: bytes={start}-{}\r\n", end - 1)), "{headers}");
        if start > 0 {
            assert!(headers.contains("if-range: \"same\"\r\n"));
        }
    }
    reader.into_inner()
}

async fn part(mut socket: TcpStream, start: u64, end: u64, total: u64, data: &[u8]) {
    let headers = format!("HTTP/1.1 206 Partial Content\r\nConnection: close\r\nETag: \"same\"\r\nContent-Range: bytes {start}-{}/{total}\r\nContent-Length: {}\r\n\r\n", end - 1, end - start);
    socket.write_all(headers.as_bytes()).await.unwrap();
    socket.write_all(data).await.unwrap();
}

fn wav(total: u64) -> Vec<u8> {
    let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\0\0\0\0".to_vec();
    bytes[4..8].copy_from_slice(&(total as u32 - 8).to_le_bytes());
    bytes[40..44].copy_from_slice(&(total as u32 - 44).to_le_bytes());
    bytes.resize(BLOCK as usize, 0x20);
    bytes
}

fn stage() -> (PlaybackFile, File) {
    PlaybackFile::stage(&crate::tests::temp_dir(), "progressive", "wav", 0).unwrap()
}

#[test]
fn plays_before_completion_and_seeks_to_a_hole_before_backfilling() {
    run(async {
        let (server, stream) = fixture().await;
        let total = BLOCK * 3 + 32000;
        let (release, wait) = oneshot::channel();
        let serving = tokio::spawn(async move {
            let first = accept(&server, Some((0, BLOCK))).await;
            part(first, 0, BLOCK, total, &wav(total)).await;
            let second = accept(&server, Some((BLOCK, 2 * BLOCK))).await;
            wait.await.unwrap();
            let zero = vec![0; BLOCK as usize];
            part(second, BLOCK, 2 * BLOCK, total, &zero).await;
            let last = accept(&server, Some((3 * BLOCK, total))).await;
            part(last, 3 * BLOCK, total, total, &vec![0x40; 32000]).await;
            let third = accept(&server, Some((2 * BLOCK, 3 * BLOCK))).await;
            part(third, 2 * BLOCK, 3 * BLOCK, total, &zero).await;
        });
        let client = Client::builder().no_proxy().build().unwrap();
        let (resp, len) = request(&client, &stream, true).await.unwrap();
        let (file, handle) = stage();
        let transfer = Transfer::start(client, stream, resp, handle, len.unwrap());
        let ranges = transfer.guard.ranges.clone();
        let (playback, audio, task) = transfer.prepare(&file.path, Quality::HiRes, true).await.unwrap();
        assert_eq!(audio.status.sample_rate_hz, Some(8000));
        let mut source = audio.decoder;
        assert!(!task.is_finished());
        assert!(source.next().unwrap() > 0.2);
        let mut reader = Reader::open(&file.path, &ranges, false).unwrap();
        assert_eq!(reader.seek(SeekFrom::End(-2)).unwrap(), total - 2);
        assert!(reader.seek(SeekFrom::Current(-(total as i64))).is_err());
        assert_eq!(reader.stream_position().unwrap(), total - 2);
        let target = Duration::from_secs(99);
        source.try_seek(target).unwrap();
        assert_eq!(source.next(), Some(0.0));
        let ranges = playback.guard.ranges.clone();
        tokio::task::spawn_blocking(move || {
            let blocks = ranges.blocks.lock().unwrap();
            let (blocks, _) = ranges.changed.wait_timeout_while(blocks, Duration::from_secs(2), |s| s.requested != Some(3)).unwrap();
            assert_eq!(blocks.requested, Some(3));
        }).await.unwrap();
        assert_eq!(source.next(), Some(0.0));
        assert_eq!(playback.clock.position(), target);
        assert!(playback.clock.buffering.load(Relaxed));
        let reopened = playback.reopen(&file.path).unwrap();
        assert_eq!(reopened.clock.position(), target);
        release.send(()).unwrap();
        task.await.unwrap().unwrap();
        serving.await.unwrap();
        assert_eq!(file.path.metadata().unwrap().len(), total);
        let mut tail = [0; 5];
        assert_eq!(reader.read(&mut tail).unwrap(), 2);
        assert_eq!(tail, [0x40, 0x40, 0, 0, 0]);
        assert_eq!(reader.read(&mut tail).unwrap(), 0);
        assert_eq!(reader.seek(SeekFrom::Start(2 * BLOCK - 4)).unwrap(), 2 * BLOCK - 4);
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(tail, [0; 5]);
        let first = reopened.ready.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(first.samples[0] > 0.49);
        source.try_seek(Duration::ZERO).unwrap();
        assert_eq!(reopened.clock.position(), target);
    });
}

#[test]
fn never_exposes_wrong_or_truncated_ranges_and_cancellation_wakes_readers() {
    run(async {
        for fault in ["offset", "short", "changed", "unavailable", "cancel"] {
            let (server, stream) = fixture().await;
            let (started, waiting) = oneshot::channel();
            let total = BLOCK + 4096;
            let serving = tokio::spawn(async move {
                let first = accept(&server, Some((0, BLOCK))).await;
                part(first, 0, BLOCK, total, &wav(total)).await;
                let second = accept(&server, Some((BLOCK, total))).await;
                started.send(()).unwrap();
                match fault {
                    "offset" => part(second, BLOCK - 1, total, total, &[0; 4097]).await,
                    "changed" => part(second, BLOCK, total, total + 1, &[0; 4096]).await,
                    "short" => part(second, BLOCK, total, total, &[0; 2048]).await,
                    "unavailable" => {
                        let mut second = second;
                        second.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n").await.unwrap();
                    }
                    _ => std::future::pending().await,
                }
            });
            let client = Client::builder().no_proxy().build().unwrap();
            let (resp, len) = request(&client, &stream, true).await.unwrap();
            let (file, handle) = stage();
            let transfer = Transfer::start(client, stream, resp, handle, len.unwrap());
            let ranges = transfer.guard.ranges.clone();
            let mut reader = Reader::open(&file.path, &ranges, false).unwrap();
            reader.seek(SeekFrom::Start(BLOCK)).unwrap();
            let reading = tokio::task::spawn_blocking(move || reader.read(&mut [0; 1]));
            waiting.await.unwrap();
            if fault == "cancel" {
                drop(transfer.guard);
                assert!(transfer.task.await.unwrap_err().is_cancelled());
                serving.abort();
            } else {
                assert!(transfer.task.await.unwrap().is_err());
                serving.await.unwrap();
            }
            assert_eq!(reading.await.unwrap().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
            assert_eq!(ranges.failure.get().is_some(), fault != "cancel");
            if fault == "unavailable" {
                assert!(ranges.failure.get().unwrap().contains("HTTP 503"));
            }
            let path = file.path.clone();
            drop(file);
            assert!(!path.exists());
        }
    });
}

#[test]
fn disconnected_stream_stops_at_last_played_frame_and_can_retry_without_advancing() {
    run(async {
        let (server, mut stream) = fixture().await;
        stream.cacheable = false;
        let (release, wait) = oneshot::channel();
        let serving = tokio::spawn(async move {
            let total = BLOCK + 4096;
            let first = accept(&server, Some((0, BLOCK))).await;
            part(first, 0, BLOCK, total, &wav(total)).await;
            let second = accept(&server, Some((BLOCK, total))).await;
            wait.await.unwrap();
            drop(second);
        });
        let engine = AudioEngine::new(crate::tests::temp_dir(), Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        let track = Track { source: "alist".into(), id: "partial".into(), ..Default::default() };
        let id = engine.begin_play(false);
        let (mut file, _, transfer) = engine.stage_stream(Some(id), &track, &stream).await.unwrap();
        let (playback, mut audio, task) = transfer.unwrap().prepare(&file.path, stream.quality, false).await.unwrap();
        assert!(audio.decoder.nth(255).unwrap() > 0.2);
        let pos = playback.clock.position();
        assert_eq!(pos, Duration::from_millis(32));
        file.progressive = Some(playback);
        let (sink, _output) = rodio::Player::new();
        sink.append(audio.decoder);
        {
            let mut st = engine.state.lock().unwrap();
            st.status.duration_sec = audio.status.duration_sec;
            st.status.current_track = Some(track.clone());
            st.status.active_source = Some(stream.resolved_from);
            st.status.playing = true;
            st.file = Some(file);
            st.sink = Some(Arc::new(sink));
        }
        assert!(engine.finish_play(id, crate::QueueUpdate::Insert(&track)));
        let revision = engine.status_revision();
        release.send(()).unwrap();
        serving.await.unwrap();
        assert!(task.await.unwrap().is_err());
        engine.state.lock().unwrap().poll_playback();
        let status = engine.status();
        assert!(!status.playing && status.active_source.is_none());
        assert_eq!(status.position_sec, pos.as_secs_f64());
        assert_eq!(engine.state.lock().unwrap().resume_at(&status), Some((pos, true)));
        assert_ne!(engine.status_revision(), revision);
        assert!(engine.take_finished_auto_next().is_none());
        assert!(engine.take_playback_error().unwrap().contains("分段"));
        assert!(engine.take_playback_error().is_none());
    });
}

fn mono_format() -> Format {
    Format {
        rate: SampleRate::new(8).unwrap(),
        channels: ChannelCount::new(1).unwrap(),
        duration: Some(Duration::from_secs(4)),
    }
}

#[test]
fn worker_seek_failure_keeps_the_previous_position_instead_of_reporting_eof() {
    let format = mono_format();
    let (_, decoder) = rodio::mixer::mixer(format.channels, format.rate);
    let mut pcm = format.source(vec![1.0], Duration::ZERO, move || Ok(decoder)).unwrap();
    assert_eq!(pcm.next(), Some(1.0));
    pcm.try_seek(Duration::from_secs(3)).unwrap();
    while pcm.ready.recv_timeout(Duration::from_secs(1)).is_ok() {}
    assert!(pcm.clock.failure.get().unwrap().contains("跳转"));
    assert_eq!(pcm.clock.position(), Duration::from_millis(125));
}

#[test]
fn buffering_silence_does_not_consume_fade_frames() {
    let (free, _requests) = mpsc::sync_channel(2);
    let (output, ready) = mpsc::sync_channel(1);
    let clock = Arc::new(Clock::default());
    let packet = |samples| Packet { serial: 0, seek: Duration::ZERO, samples };
    let pcm = Pcm {
        format: mono_format(),
        clock: clock.clone(),
        free,
        ready,
        serial: Arc::new(AtomicU64::new(0)),
        packet: packet(vec![1.0; 2]),
        offset: 0,
        frame: 0,
        silence: 0,
    };
    let controls = Arc::new(crate::effects::Controls::default());
    controls.set_fade(true);
    let mut source = crate::effects::Equalizer::new(pcm, controls, 4.0, Some(clock.clone()));
    assert_eq!([source.next(), source.next()], [Some(0.0), Some(0.125)]);
    assert!(source.by_ref().take(24).eq([0.0; 24]));
    assert_eq!(clock.position(), Duration::from_millis(250));
    output.send(packet(vec![1.0; 2])).unwrap();
    assert_eq!([source.next(), source.next()], [Some(0.25), Some(0.375)]);
}

#[test]
fn ignored_ranges_reuse_the_body_and_downloads_reject_partial_or_stream_only_media() {
    run(async {
        let (server, mut stream) = fixture().await;
        let serving = tokio::spawn(async move {
            let mut first = accept(&server, Some((0, BLOCK))).await;
            first.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfull").await.unwrap();
            let second = accept(&server, None).await;
            part(second, 0, BLOCK, BLOCK * 2, &wav(BLOCK * 2)).await;
        });
        let engine = AudioEngine::new(crate::tests::temp_dir(), Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        let (resp, len) = request(engine.http_client(), &stream, true).await.unwrap();
        assert_eq!(len, None);
        assert_eq!(resp.bytes().await.unwrap().as_ref(), b"full");
        let track = Track { id: "x".into(), source: "alist".into(), ..Default::default() };
        assert!(engine.download_stream(&track, &stream, 1).await.is_err());
        serving.await.unwrap();
        assert!(engine.storage.get_offline_cache(&track.key()).unwrap().is_none());
        stream.cacheable = false;
        assert!(matches!(engine.download_stream(&track, &stream, 1).await, Err(AudioError::Rejected(_))));
    });
}

#[test]
fn rejected_ranges_fall_back_and_only_the_current_complete_file_can_publish() {
    run(async {
        let (server, stream) = fixture().await;
        let serving = tokio::spawn(async move {
            let mut first = accept(&server, Some((0, BLOCK))).await;
            first.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await.unwrap();
            let mut full = accept(&server, None).await;
            let headers = format!("HTTP/1.1 200 OK\r\nContent-Length: {BLOCK}\r\nConnection: close\r\n\r\n");
            full.write_all(headers.as_bytes()).await.unwrap();
            full.write_all(&wav(BLOCK)).await.unwrap();
        });
        let engine = AudioEngine::new(crate::tests::temp_dir(), Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        let track = Track { source: "alist".into(), id: "file".into(), ..Default::default() };
        let old = engine.begin_play(false);
        let id = engine.begin_play(false);
        let (file, entry, transfer) = engine.stage_stream(Some(id), &track, &stream).await.unwrap();
        serving.await.unwrap();
        assert!(transfer.is_none());
        let path = file.path.clone();
        let (sink, _output) = rodio::Player::new();
        sink.append(rodio::source::SineWave::new(440.0));
        {
            let mut state = engine.state.lock().unwrap();
            state.file = Some(file);
            state.sink = Some(Arc::new(sink));
        }
        assert!(engine.finish_play(id, crate::QueueUpdate::Insert(&track)));
        let mut partial = entry.clone();
        partial.size_bytes += 1;
        engine.publish_playing(id, &partial, 1);
        engine.publish_playing(old, &entry, 1);
        assert!(engine.storage.get_offline_cache(&track.key()).unwrap().is_none());
        engine.publish_playing(id, &entry, 1);
        assert!(engine.pin_cached_download(&track).unwrap());
        engine.stop();
        engine.delete_download(&track.key()).unwrap();
        assert!(!path.exists());
    });
}

#[test]
fn superseding_a_stalled_request_drops_its_stage_without_waiting_for_the_server() {
    run(async {
        let (server, stream) = fixture().await;
        let dir = crate::tests::test_dir();
        let engine = AudioEngine::new(&dir, Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        let id = engine.begin_play(false);
        let pending = engine.clone();
        let request = tokio::spawn(async move {
            pending.cache_and_play_stream(id, &Track::default(), &stream, 1).await
        });
        let _stalled = accept(&server, Some((0, BLOCK))).await;
        let next = engine.begin_play(false);
        assert!(matches!(request.await.unwrap(), Err(AudioError::Rejected(_))));
        assert!(engine.is_current(next) && engine.status().loading);
        std::fs::remove_dir(dir).unwrap();
    });
}
