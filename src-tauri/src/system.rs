use super::{AppState, CmdResult};
use music_audio::AudioEngine;
use music_storage::Storage;
use std::sync::mpsc;
use tauri::{Manager, State};

const KEEP_AWAKE: &str = "keepAwake";
const UNAVAILABLE: &str = "仅 Windows 正式版支持此设置。";

struct Power(mpsc::Sender<bool>);

fn supported() -> bool {
    cfg!(all(windows, not(any(test, debug_assertions)))) && !tauri::is_dev()
}

fn keep_awake(storage: &Storage) -> CmdResult<bool> {
    storage.setting(KEEP_AWAKE).map(|v| v.unwrap_or(false))
        .map_err(|e| format!("无法读取防休眠设置：{e}"))
}

#[derive(serde::Serialize)]
pub(super) struct Settings {
    auto_start: CmdResult<bool>,
    keep_awake: CmdResult<bool>,
    supported: bool,
}

#[tauri::command]
pub(super) fn system_settings(state: State<'_, AppState>) -> Option<Settings> {
    #[cfg(windows)]
    return Some(Settings {
        auto_start: win::auto_start(None),
        keep_awake: keep_awake(&state.agg.storage),
        supported: supported(),
    });
    #[cfg(not(windows))]
    {
        let _ = state;
        None
    }
}

#[tauri::command]
pub(super) fn set_auto_start(enabled: bool) -> CmdResult<bool> {
    #[cfg(windows)]
    if supported() {
        return win::auto_start(Some(enabled));
    }
    #[cfg(not(windows))]
    let _ = enabled;
    Err(UNAVAILABLE.into())
}

#[tauri::command]
pub(super) fn set_keep_awake(app: tauri::AppHandle, state: State<'_, AppState>, enabled: bool) -> CmdResult<bool> {
    let power = app.try_state::<Power>().ok_or(UNAVAILABLE)?;
    state.agg.storage.save_setting(KEEP_AWAKE, &enabled)
        .map_err(|e| format!("无法保存防休眠设置：{e}"))?;
    power.inner().0.send(enabled).map_err(|_| "防休眠服务已停止，请重启 Music1。")?;
    Ok(enabled)
}

pub(super) fn start(app: &tauri::App, audio: AudioEngine, storage: &Storage) -> std::io::Result<()> {
    #[cfg(windows)]
    if supported() {
        use tauri::Emitter;
        // A damaged preference should not prevent startup. Settings shows the read error.
        let enabled = keep_awake(storage).unwrap_or(false);
        let (tx, rx) = mpsc::channel();
        let handle = app.handle().clone();
        std::thread::Builder::new().name("music1-power".into()).spawn(move || {
            monitor(enabled, rx, || audio.lyric_clock().1, win::set_awake, || {
                let _ = handle.emit_to("main", "playback-error", "Windows 无法更改防休眠状态。");
            });
        })?;
        app.manage(Power(tx));
    }
    #[cfg(not(windows))]
    let _ = (app, audio, storage);
    Ok(())
}

// Execution state belongs to the calling OS thread. Block completely while disabled.
#[cfg(any(windows, test))]
fn monitor(
    mut enabled: bool,
    rx: mpsc::Receiver<bool>,
    mut playing: impl FnMut() -> bool,
    mut apply: impl FnMut(bool) -> bool,
    mut warn: impl FnMut(),
) {
    use std::time::Duration;
    let mut active = false;
    let mut failed = false;
    loop {
        let required = enabled && playing();
        if required == active || apply(required) {
            active = required;
            failed = false;
        } else if !failed {
            warn();
            failed = true;
        }
        if enabled || active {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(next) => enabled = next,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let Ok(next) = rx.recv() else { break };
            enabled = next;
        }
    }
    if active {
        apply(false);
    }
}

#[cfg(windows)]
mod win {
    use super::CmdResult;
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::{w, PCWSTR},
        Win32::{
            Foundation::ERROR_FILE_NOT_FOUND,
            System::{
                Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED},
                Registry::{RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ},
            },
        },
    };

    const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const NAME: PCWSTR = w!("Music1");
    // Windows limits a Run command to 260 characters, plus the terminating NUL.
    const CAPACITY: usize = 261;

    pub(super) fn auto_start(change: Option<bool>) -> CmdResult<bool> {
        let path = std::env::current_exe().map_err(|e| format!("无法定位 Music1：{e}"))?;
        let quote = u16::from(b'"');
        let command: Vec<u16> = std::iter::once(quote).chain(path.as_os_str().encode_wide())
            .chain([quote, 0]).collect();
        if command.len() > CAPACITY {
            return Err("Music1 路径过长，请移到较短的路径后再设置自动启动。".into());
        }
        if change == Some(true) {
            unsafe {
                RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0,
                    Some(command.as_ptr().cast()), std::mem::size_of_val(command.as_slice()) as u32)
            }.ok().map_err(|e| format!("无法开启自动启动：{e}"))?;
        }
        let mut value = [0u16; CAPACITY];
        let mut bytes = std::mem::size_of_val(&value) as u32;
        let status = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None,
                Some(value.as_mut_ptr().cast()), Some(&mut bytes))
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        status.ok().map_err(|e| format!("无法读取自动启动设置：{e}"))?;
        let registered = &value[..bytes as usize / 2] == command.as_slice();
        if registered && change == Some(false) {
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) }
                .ok().map_err(|e| format!("无法关闭自动启动：{e}"))?;
            return Ok(false);
        }
        Ok(registered)
    }

    pub(super) fn set_awake(active: bool) -> bool {
        let flags = if active {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
        } else {
            ES_CONTINUOUS
        };
        unsafe { SetThreadExecutionState(flags).0 != 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_request_tracks_playback_and_clears_on_disable_and_shutdown() {
        let (tx, rx) = mpsc::channel();
        for enabled in [true, true, true, true, false, true] {
            tx.send(enabled).unwrap();
        }
        drop(tx);
        let mut playback = [true, true, false, true, true].into_iter();
        let mut changes = Vec::new();
        monitor(false, rx, || playback.next().unwrap(), |active| {
            changes.push(active);
            true
        }, || panic!("unexpected power error"));
        assert_eq!(changes, [true, false, true, false, true, false]);
    }
}
