use super::{AppState, CmdResult};
use music_model::{Normalization, Track};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{Emitter, Manager, State};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub preset: String,
    options: BTreeMap<String, i32>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            preset: "original".into(),
            options: BTreeMap::new(),
        }
    }
}

impl Preferences {
    fn apply_lyric_startup(&mut self) {
        if let Some(&mode @ (1 | 2)) = self.options.get("lyrics.startup") {
            self.options.insert("lyrics.visible".into(), i32::from(mode == 1));
        }
    }

    fn reset_lyric_style(&mut self) -> Vec<String> {
        let mut removed = Vec::new();
        self.options.retain(|key, _| {
            let style = matches!(key.strip_prefix("lyrics."), Some(
                "size" | "vSize" | "width" | "height" | "preview" | "vPreview" |
                "align" | "vAlign" | "highlight" | "vHighlight" | "color" | "vColor" |
                "baseColor" | "vBaseColor" | "edgeColor" | "font" | "bold" | "italic" |
                "outline" | "shadow" | "opacity" | "backdrop" | "karaoke" | "translation"
            ));
            if style {
                removed.push(key.clone());
            }
            !style
        });
        removed
    }

    pub fn apply_audio(&self, audio: &music_audio::AudioEngine) {
        audio.set_normalization(match self.options.get("normalize") {
            Some(1) => Normalization::Estimate,
            Some(2) => Normalization::Track,
            Some(3) => Normalization::Album,
            _ => Normalization::Off,
        });
        audio.set_fade(self.options.get("fade") == Some(&1));
        audio.set_gapless(self.auto_next() && self.options.get("gapless") != Some(&0));
        audio.set_memory_playback(self.options.get("memoryPlayback") == Some(&1));
        for (key, &ms) in &self.options {
            if let Some(endpoint) = key.strip_prefix("outputDelay.") {
                audio.set_lyric_delay(endpoint, ms);
            }
        }
    }

    pub fn software_rendering(&self) -> bool {
        self.options.get("softwareRendering") == Some(&1)
    }

    pub fn auto_next(&self) -> bool {
        self.options.get("autoNext") != Some(&0)
    }

    pub fn remember_queue(&self) -> bool {
        self.options.get("rememberQueue") != Some(&0)
    }

    pub fn exit_on_close(&self) -> bool {
        self.options.get("exitOnClose") == Some(&1)
    }
}

pub struct Profile {
    pub dir: PathBuf,
    pub prefs: Mutex<Preferences>,
}

impl Profile {
    pub fn open(dir: PathBuf) -> std::io::Result<Self> {
        let path = dir.join("preferences.json");
        let mut prefs: Preferences = if path.try_exists()? {
            serde_json::from_slice(&fs::read(path)?)
                .map_err(|e| std::io::Error::other(format!("preferences.json 格式错误：{e}")))?
        } else {
            Preferences::default()
        };
        prefs.apply_lyric_startup();
        Ok(Self {
            dir,
            prefs: Mutex::new(prefs),
        })
    }

    pub fn update(&self, edit: impl FnOnce(&mut Preferences)) -> CmdResult<()> {
        let mut current = self.prefs.lock().unwrap();
        let mut next = current.clone();
        edit(&mut next);
        let path = self.dir.join("preferences.json");
        let tmp = self
            .dir
            .join(format!("preferences-{}.tmp", std::process::id()));
        let save = || -> std::io::Result<()> {
            let mut file = File::create_new(&tmp)?;
            file.write_all(&serde_json::to_vec_pretty(&next)?)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, path)
        };
        if let Err(e) = save() {
            let _ = fs::remove_file(tmp);
            return Err(format!("无法保存偏好设置：{e}"));
        }
        *current = next;
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LibraryHistory {
    recent: Vec<Track>,
    searches: Vec<String>,
    following: Vec<String>,
    blocked: Vec<String>,
}

#[derive(Serialize)]
pub struct InitialProfile {
    pid: u32,
    dir: PathBuf,
    prefs: Preferences,
    history: Option<LibraryHistory>,
}

#[tauri::command]
pub fn load_profile(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    legacy: Option<LibraryHistory>,
    lyrics: BTreeMap<String, i32>,
) -> CmdResult<InitialProfile> {
    let profile = &state.profile;
    let history = if window.label() == "main" {
        let db = &state.agg.storage;
        let saved = db
            .setting::<LibraryHistory>("history")
            .map_err(|e| e.to_string())?;
        if let (None, Some(mut history)) = (&saved, legacy) {
            history.recent.truncate(100);
            history.searches.truncate(12);
            profile.update(|prefs| {
                for (key, value) in lyrics {
                    if key.starts_with("lyrics.") {
                        prefs.options.entry(key).or_insert(value);
                    }
                }
            })?;
            db.save_setting("history", &history)
                .map_err(|e| e.to_string())?;
            for (key, value) in &profile.prefs.lock().unwrap().options {
                let _ = window.emit_to("desktop-lyrics", "preference-changed", (key, value));
            }
            Some(history)
        } else {
            saved
        }
    } else {
        None
    };
    Ok(InitialProfile {
        pid: std::process::id(),
        dir: profile.dir.clone(),
        prefs: profile.prefs.lock().unwrap().clone(),
        history,
    })
}

#[tauri::command]
pub fn save_history(state: State<'_, AppState>, history: LibraryHistory) -> CmdResult<()> {
    state
        .agg
        .storage
        .save_setting("history", &history)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_preference(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    key: String,
    value: i32,
) -> CmdResult<()> {
    let endpoint = key.strip_prefix("outputDelay.");
    if endpoint.is_some_and(|id| id.is_empty() || !(-2000..=2000).contains(&value)) {
        return Err("请选择输出设备，歌词延迟范围为 −2000 至 2000 毫秒".into());
    }
    if key == "normalize" && !(0..=3).contains(&value) {
        return Err("无效的音量平衡模式".into());
    }
    state.profile.update(|prefs| {
        prefs.options.insert(key.clone(), value);
    })?;
    if let Some(endpoint) = endpoint {
        state.agg.audio.set_lyric_delay(endpoint, value);
    } else if matches!(key.as_str(), "normalize" | "fade" | "memoryPlayback" | "gapless" | "autoNext") {
        state.profile.prefs.lock().unwrap().apply_audio(&state.agg.audio);
    }
    app.emit("preference-changed", (key, value))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn reset_lyric_style(state: State<'_, AppState>, app: tauri::AppHandle) -> CmdResult<()> {
    let mut removed = Vec::new();
    state.profile.update(|prefs| removed = prefs.reset_lyric_style())?;
    for key in removed {
        app.emit("preference-changed", (key, ())).map_err(|e| e.to_string())?;
    }
    Ok(())
}

 #[tauri::command]
 pub fn open_folder(path: PathBuf) -> CmdResult<()> {
     if !path.is_absolute() || !path.is_dir() {
         return Err("文件夹不可用，请检查目录和磁盘连接".into());
     }
     #[cfg(windows)]
     let program = "explorer.exe";
     #[cfg(target_os = "macos")]
     let program = "open";
     #[cfg(not(any(windows, target_os = "macos")))]
     let program = "xdg-open";
     std::process::Command::new(program).arg(path).spawn()
         .map(|_| ()).map_err(|e| format!("无法打开文件夹：{e}"))
 }
 
pub fn profile_dir(app: &tauri::App) -> tauri::Result<PathBuf> {
    let home = app.path().home_dir()?;
    #[cfg(debug_assertions)]
    let home = option_env!("MUSIC1_DEV_HOME")
        .map(PathBuf::from)
        .unwrap_or(home);
    Ok(home.join(".music1"))
}

pub fn default_cache(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use windows::{core::PCWSTR, Win32::Storage::FileSystem::GetDriveTypeW};
        let system = std::env::var("SystemDrive").unwrap_or_default();
        for letter in 'D'..='Z' {
            if format!("{letter}:").eq_ignore_ascii_case(&system) {
                continue;
            }
            let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
            // DRIVE_FIXED only: never default to removable media or a network share.
            if unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } == 3 {
                return PathBuf::from(format!(r"{letter}:\Music1\Cache"));
            }
        }
        let _ = dir;
        PathBuf::new()
    }
    #[cfg(not(windows))]
    dir.join("cache")
}

#[tauri::command]
pub fn choose_folder(window: tauri::WebviewWindow) -> CmdResult<Option<String>> {
    #[cfg(windows)]
    {
        use windows::Win32::{
            Foundation::ERROR_CANCELLED,
            System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER},
            UI::Shell::{
                FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
                SIGDN_FILESYSPATH,
            },
        };
        let owner = window.hwnd().map_err(|e| e.to_string())?;
        // Synchronous commands run on the WebView's initialized STA. Release the shell-owned string even on invalid UTF-16.
        let pick = || -> windows::core::Result<Option<String>> {
            unsafe {
                let dialog: IFileOpenDialog =
                    CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
                if let Err(e) = dialog.Show(Some(owner)) {
                    if e.code() == ERROR_CANCELLED.to_hresult() {
                        return Ok(None);
                    }
                    return Err(e);
                }
                let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let text = path.to_string();
                CoTaskMemFree(Some(path.as_ptr().cast()));
                Ok(Some(text?))
            }
        };
        pick().map_err(|e| format!("无法选择目录：{e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        Err("请直接填写目录的绝对路径".into())
    }
}
