use super::{AlistConnector, AppConfig, AppState, CmdResult, Storage};
use music_alist::FolderPage;
use serde::{Deserialize, Serialize};
use music_storage::{alist_source as source, ALIST_SCAN_KEY as KEY};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::async_runtime::{spawn, JoinHandle};
use tauri::{Emitter, State};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Idle,
    Running,
    Paused,
    Failed,
    Done,
}

#[derive(Serialize)]
pub struct Progress {
    state: Phase,
    count: usize,
    folders: usize,
    path: String,
    error: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Job {
    source: u64,
    #[serde(default)]
    scan_id: i64,
    state: Phase,
    count: usize,
    folders: usize,
    // Descend before fetching the parent's next page: at most one page of siblings per level.
    pending: Vec<(String, u32)>,
    #[serde(skip)]
    error: Option<String>,
}

impl Job {
    fn load(storage: &Storage, cfg: &AppConfig, restart: bool) -> CmdResult<Self> {
        let source = source(cfg);
        if !restart {
            if let Some(mut job) = storage.setting::<Self>(KEY).map_err(|e| e.to_string())? {
                if job.source == source && job.pending.is_empty() == (job.state == Phase::Done) {
                    match job.state {
                        Phase::Running => job.state = Phase::Idle,
                        Phase::Failed => job.error = Some("上次扫描失败，请继续扫描重试".into()),
                        _ => {}
                    }
                    return Ok(job);
                }
            }
        }
        Ok(Self {
            source,
            scan_id: storage.next_alist_scan_id().map_err(|e| e.to_string())?,
            state: Phase::Idle,
            count: 0,
            folders: 0,
            pending: vec![(cfg.alist_root_path.clone(), 1)],
            error: None,
        })
    }

    fn progress(&self) -> Progress {
        Progress {
            state: self.state,
            count: self.count,
            folders: self.folders,
            path: self.pending.last().map(|p| p.0.clone()).unwrap_or_default(),
            error: self.error.clone(),
        }
    }

    fn save(&mut self, storage: &Storage, tracks: &[music_model::Track]) {
        if let Err(e) = storage.save_alist_scan(self.source, self.scan_id, self.state == Phase::Done, tracks, self) {
            self.state = Phase::Failed;
            self.error = Some(format!("保存扫描进度失败：{e}"));
        }
    }

    fn finish_page(&mut self, storage: &Storage, result: music_alist::Result<FolderPage>) {
        let page = match result {
            Ok(page) => page,
            Err(e) => {
                self.state = Phase::Failed;
                self.error = Some(e.to_string());
                self.save(storage, &[]);
                return;
            }
        };
        let count = page.tracks.len();
        let cursor = self.pending.pop().unwrap();
        let remaining = self.pending.len();
        self.count += count;
        if page.has_more {
            self.pending.push((page.path, cursor.1 + 1));
        } else {
            self.folders += 1;
        }
        self.pending
            .extend(page.folders.into_iter().rev().map(|path| (path, 1)));
        if self.pending.is_empty() {
            self.state = Phase::Done;
        }
        self.save(storage, &page.tracks);
        if self.state == Phase::Failed {
            self.pending.truncate(remaining);
            self.pending.push(cursor);
            self.count -= count;
            if !page.has_more {
                self.folders -= 1;
            }
        }
    }
}

#[derive(Default)]
struct Session {
    job: Option<Job>,
    worker: Option<JoinHandle<()>>,
    generation: u64,
}

impl Session {
    fn stop(&mut self) {
        self.generation += 1;
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

#[derive(Default)]
pub struct Scan(Arc<Mutex<Session>>);

impl Scan {
    pub fn save_config(&self, storage: &Storage, mut cfg: AppConfig) -> CmdResult<()> {
        cfg.alist_url = cfg.alist_url.trim().to_owned();
        cfg.alist_dir = cfg.alist_dir.trim().to_owned();
        let next = source(&cfg);
        let mut session = self.0.lock().unwrap();
        storage.update_config(|saved| {
            saved.alist_url = cfg.alist_url;
            saved.alist_dir = cfg.alist_dir;
            saved.alist_mode = cfg.alist_mode;
            saved.alist_root_path = cfg.alist_root_path;
            saved.alist_token = cfg.alist_token;
        }).map_err(|e| e.to_string())?;
        if session.job.as_ref().is_some_and(|job| job.source != next) {
            session.stop();
            session.job = None;
        }
        Ok(())
    }
}

#[tauri::command]
pub async fn browse_alist(
    state: State<'_, AppState>,
    scan: State<'_, Scan>,
    path: String,
    page: u32,
) -> CmdResult<FolderPage> {
    let storage = &state.agg.storage;
    let generation = scan.inner().0.lock().unwrap().generation;
    let cfg = storage.get_config().map_err(|e| e.to_string())?;
    let result = state.agg.alist.list_folder(&cfg, &path, page).await.map_err(|e| e.to_string())?;
    let session = scan.inner().0.lock().unwrap();
    if source(&storage.get_config().map_err(|e| e.to_string())?) != source(&cfg) {
        return Err("网盘设置已更改，请重新打开目录".into());
    }
    if session.generation == generation {
        storage.upsert_indexed_tracks("alist", &result.tracks).map_err(|e| e.to_string())?;
    }
    Ok(result)
}

async fn run(
    app: tauri::AppHandle,
    scan: Arc<Mutex<Session>>,
    generation: u64,
    storage: Arc<Storage>,
    alist: AlistConnector,
    cfg: AppConfig,
) {
    loop {
        tokio::time::sleep(Duration::from_millis(750)).await;
        let (path, page) = {
            let session = scan.lock().unwrap();
            if session.generation != generation {
                return;
            }
            session.job.as_ref().unwrap().pending.last().unwrap().clone()
        };
        let result = alist.list_folder(&cfg, &path, page).await;
        let mut session = scan.lock().unwrap();
        // abort() cannot interrupt a response already being handled. Fence the write as well.
        if session.generation != generation {
            return;
        }
        let job = session.job.as_mut().unwrap();
        job.finish_page(&storage, result);
        if job.state != Phase::Running {
            session.generation += 1;
            session.worker = None;
            drop(session);
            let _ = app.emit_to("main", "alist-indexed", ());
            return;
        }
    }
}

#[tauri::command]
pub async fn alist_scan(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    scan: State<'_, Scan>,
    action: String,
) -> CmdResult<Progress> {
    let storage = &state.agg.storage;
    let mut session = scan.inner().0.lock().unwrap();
    if action == "status" {
        if let Some(job) = &session.job {
            return Ok(job.progress());
        }
    }
    let cfg = storage.get_config().map_err(|e| e.to_string())?;
    let restart = action == "restart";
    if restart || session.job.as_ref().is_none_or(|job| job.source != source(&cfg)) {
        let job = Job::load(storage, &cfg, restart)?;
        session.stop();
        session.job = Some(job);
    }
    let job = session.job.as_mut().unwrap();
    let next = match (action.as_str(), job.state) {
        ("start", Phase::Idle) | ("resume", Phase::Paused | Phase::Failed) | ("restart", _) => {
            Phase::Running
        }
        ("pause", Phase::Running) => Phase::Paused,
        ("status" | "start" | "pause" | "resume", _) => return Ok(job.progress()),
        _ => return Err("未知的扫描操作".into()),
    };
    job.state = next;
    job.error = None;
    job.save(storage, &[]);
    let progress = job.progress();
    if progress.state == Phase::Running {
        session.worker = Some(spawn(run(
            app,
            scan.inner().0.clone(),
            session.generation,
            storage.clone(),
            state.agg.alist.clone(),
            cfg,
        )));
    } else {
        session.stop();
    }
    Ok(progress)
}
