use super::{AppState, CmdResult};
use tauri::{AppHandle, State};

#[derive(Default)]
pub struct Hotkeys {
    #[cfg(windows)]
    worker: std::sync::Mutex<Option<win::Worker>>,
}

impl Hotkeys {
    pub fn shutdown(&self) {
        #[cfg(windows)]
        if let Some(worker) = self.worker.lock().unwrap().take() {
            worker.stop();
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Binding {
    action: String,
    chord: String,
    enabled: bool,
    media: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Settings {
    enabled: bool,
    bindings: Vec<Binding>,
}

#[derive(serde::Serialize)]
struct Conflict {
    action: &'static str,
    media: bool,
}

#[derive(serde::Serialize)]
pub struct Status {
    #[serde(flatten)]
    settings: Settings,
    conflicts: Vec<Conflict>,
}

#[tauri::command]
pub async fn global_shortcuts(
    app: AppHandle,
    state: State<'_, AppState>,
    keys: State<'_, Hotkeys>,
    enabled: Option<bool>,
    bindings: Option<Vec<Binding>>,
    reset: Option<bool>,
) -> CmdResult<Option<Status>> {
    #[cfg(not(windows))]
    {
        let _ = (app, state, keys, enabled, bindings, reset);
        Ok(None)
    }
    #[cfg(windows)]
    {
        const KEY: &str = "globalShortcuts";
        let mut worker = keys.worker.lock().unwrap();
        let db = &state.agg.storage;
        let mut settings = db.setting::<win::Saved>(KEY).map_err(|e| e.to_string())?
            .unwrap_or(win::Saved::Legacy(false)).settings();
        let changed = enabled.is_some() || bindings.is_some() || reset == Some(true);
        if let Some(enabled) = enabled {
            settings.enabled = enabled;
        }
        if let Some(bindings) = bindings {
            settings.bindings = bindings;
        }
        if reset == Some(true) {
            for (binding, (_, chord)) in settings.bindings.iter_mut().zip(win::DEFAULTS) {
                binding.chord = chord.to_string();
                binding.enabled = true;
            }
        }
        let mut conflicts = Vec::new();
        if changed || worker.as_ref().is_none_or(win::Worker::needs_retry) {
            let registrations = win::registrations(&settings)?;
            if changed {
                db.save_setting(KEY, &settings).map_err(|e| format!("无法保存快捷键设置：{e}"))?;
            }
            if let Some(active) = worker.take() {
                active.stop();
            }
            if !registrations.is_empty() {
                let (active, failed) = win::Worker::start(app, registrations)?;
                *worker = Some(active);
                conflicts = failed;
            }
        }
        Ok(Some(Status { settings, conflicts }))
    }
}

#[cfg(windows)]
mod win {
    use super::{Binding, Conflict, Settings};
    use std::{
        sync::{mpsc, Arc, atomic::{AtomicBool, Ordering}},
        thread,
    };
    use tauri::{AppHandle, Emitter};
    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{
            Input::KeyboardAndMouse::{
                RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL,
                MOD_NOREPEAT, MOD_SHIFT, VIRTUAL_KEY, VK_DOWN, VK_F1, VK_LEFT, VK_MEDIA_NEXT_TRACK,
                VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_RIGHT, VK_SPACE, VK_UP,
            },
            WindowsAndMessaging::{GetMessageW, PostThreadMessageW, MSG, WM_HOTKEY, WM_QUIT},
        },
    };

    pub const DEFAULTS: &[(&str, &str)] = &[
        ("toggle", "Ctrl+Alt+F5"),
        ("prev", "Ctrl+Alt+Left"),
        ("next", "Ctrl+Alt+Right"),
        ("louder", "Ctrl+Alt+Up"),
        ("quieter", "Ctrl+Alt+Down"),
        ("main", "Ctrl+Alt+Q"),
        ("lyrics", "Ctrl+Alt+W"),
        ("like", "Ctrl+Alt+V"),
    ];

    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    pub enum Saved {
        Legacy(bool),
        Current(Settings),
    }

    impl Saved {
        pub fn settings(self) -> Settings {
            match self {
                Self::Current(settings) => settings,
                Self::Legacy(enabled) => Settings {
                    enabled,
                    bindings: DEFAULTS.iter().map(|&(action, chord)| Binding {
                        action: action.into(), chord: chord.into(), enabled: true, media: false,
                    }).collect(),
                },
            }
        }
    }

    pub struct Registration {
        action: &'static str,
        modifiers: HOT_KEY_MODIFIERS,
        key: VIRTUAL_KEY,
        media: bool,
    }

    fn chord(value: &str) -> Result<(HOT_KEY_MODIFIERS, VIRTUAL_KEY), String> {
        let (prefix, key) = value.rsplit_once('+').ok_or("请同时按下两个修饰键和一个主键")?;
        let modifiers = match prefix {
            "Ctrl+Alt" => MOD_CONTROL | MOD_ALT,
            "Ctrl+Shift" => MOD_CONTROL | MOD_SHIFT,
            "Alt+Shift" => MOD_ALT | MOD_SHIFT,
            "Ctrl+Alt+Shift" => MOD_CONTROL | MOD_ALT | MOD_SHIFT,
            _ => return Err("请同时按下 Ctrl、Alt、Shift 中的至少两个键".into()),
        };
        let vk = match key {
            "Left" => VK_LEFT,
            "Right" => VK_RIGHT,
            "Up" => VK_UP,
            "Down" => VK_DOWN,
            "Space" => VK_SPACE,
            _ => match key.as_bytes() {
                [c @ (b'A'..=b'Z' | b'0'..=b'9')] => VIRTUAL_KEY(*c as u16),
                [b'F', n @ b'1'..=b'9'] => VIRTUAL_KEY(VK_F1.0 + (n - b'1') as u16),
                [b'F', b'1', b'0'] => VIRTUAL_KEY(VK_F1.0 + 9),
                [b'F', b'1', b'1'] => VIRTUAL_KEY(VK_F1.0 + 10),
                _ => return Err("主键支持字母、数字、方向键、空格或 F1 至 F11".into()),
            },
        };
        if (key == "L" && prefix.contains("Ctrl")) || (prefix == "Ctrl+Shift"
            && matches!(key, "Left" | "Right" | "Up" | "Down" | "D" | "M" | "K" | "Space")) {
            return Err(format!("{value} 已用于主窗口，请换一个组合键"));
        }
        Ok((modifiers | MOD_NOREPEAT, vk))
    }

    pub fn registrations(settings: &Settings) -> Result<Vec<Registration>, String> {
        let mut keys = Vec::new();
        let bindings = &settings.bindings;
        if bindings.len() != DEFAULTS.len() {
            return Err("快捷键列表不完整".into());
        }
        for (i, (binding, &(action, _))) in bindings.iter().zip(DEFAULTS).enumerate() {
            if binding.action != action {
                return Err("快捷键操作无效".into());
            }
            let (modifiers, key) = chord(&binding.chord)?;
            if binding.enabled {
                if bindings[..i].iter().any(|b| b.enabled && b.chord == binding.chord) {
                    return Err(format!("{} 已分配给其他操作，请换一个组合键", binding.chord));
                }
                if settings.enabled {
                    keys.push(Registration { action, modifiers, key, media: false });
                }
            }
            if binding.media {
                let key = match action {
                    "toggle" => VK_MEDIA_PLAY_PAUSE,
                    "prev" => VK_MEDIA_PREV_TRACK,
                    "next" => VK_MEDIA_NEXT_TRACK,
                    _ => return Err("该操作不支持多媒体键".into()),
                };
                keys.push(Registration { action, modifiers: MOD_NOREPEAT, key, media: true });
            }
        }
        Ok(keys)
    }

    pub struct Worker {
        id: u32,
        stopping: Arc<AtomicBool>,
        thread: thread::JoinHandle<()>,
        conflicted: bool,
    }

    impl Worker {
        pub fn needs_retry(&self) -> bool {
            self.conflicted || self.thread.is_finished()
        }

        pub fn start(app: AppHandle, keys: Vec<Registration>) -> Result<(Self, Vec<Conflict>), String> {
            let (ready, result) = mpsc::channel();
            let stopping = Arc::new(AtomicBool::new(false));
            let stop = stopping.clone();
            // Register, pump WM_HOTKEY and release on the same thread. No keyboard hook.
            let thread = thread::Builder::new().spawn(move || unsafe {
                let mut conflicts = Vec::new();
                let mut active = Vec::new();
                for key in keys {
                    let id = active.len() as i32;
                    if RegisterHotKey(None, id, key.modifiers, key.key.0.into()).is_ok() {
                        active.push(key.action);
                    } else {
                        conflicts.push(Conflict { action: key.action, media: key.media });
                    }
                }
                if ready.send((GetCurrentThreadId(), conflicts)).is_ok() && !active.is_empty() {
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        // A full queue can reject WM_QUIT; stop at the next message too.
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if msg.message == WM_HOTKEY {
                            if let Some(&action) = active.get(msg.wParam.0) {
                                let _ = app.emit_to("main", "global-shortcut", action);
                            }
                        }
                    }
                }
                for id in 0..active.len() {
                    let _ = UnregisterHotKey(None, id as i32);
                }
            }).map_err(|e| format!("无法启动全局快捷键：{e}"))?;
            let (id, conflicts) = result.recv().map_err(|_| "全局快捷键线程已退出")?;
            let conflicted = !conflicts.is_empty();
            Ok((Self { id, stopping, thread, conflicted }, conflicts))
        }

        pub fn stop(self) {
            if !self.thread.is_finished() {
                self.stopping.store(true, Ordering::Release);
                unsafe {
                    let _ = PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            let _ = self.thread.join();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn legacy_opt_in_preserves_shortcuts_without_claiming_media_keys() {
            let mut settings = serde_json::from_str::<Saved>("true").unwrap().settings();
            let active = registrations(&settings).unwrap();
            assert_eq!(active.len(), DEFAULTS.len());
            assert!(active.iter().all(|k| !k.media));
            settings.enabled = false;
            assert!(registrations(&settings).unwrap().is_empty());
            settings.bindings[1].enabled = false;
            settings.bindings[1].media = true;
            let saved = serde_json::to_string(&settings).unwrap();
            let restored = serde_json::from_str::<Saved>(&saved).unwrap().settings();
            let active = registrations(&restored).unwrap();
            assert_eq!(active.len(), 1);
            assert_eq!(active[0].key, VK_MEDIA_PREV_TRACK);
            assert_eq!(active[0].action, "prev");
        }

        #[test]
        fn rejects_typing_local_and_duplicate_combinations_before_registering() {
            for value in ["A", "Shift+A", "Ctrl+Alt+L", "Ctrl+Shift+Right", "Ctrl+Alt+F12"] {
                assert!(chord(value).is_err(), "{value}");
            }
            let mut settings = Saved::Legacy(true).settings();
            settings.bindings[0].chord = "Alt+Shift+S".into();
            settings.bindings[1].chord = "Alt+Shift+S".into();
            assert!(registrations(&settings).is_err());
            settings.bindings[1].enabled = false;
            let active = registrations(&settings).unwrap();
            assert_eq!(active.len(), DEFAULTS.len() - 1);
            assert_eq!(active[0].key.0, b'S' as u16);
            assert!(!active.iter().any(|k| k.action == "prev"));
        }
    }
}
