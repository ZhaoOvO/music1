use crate::lyric_unlock::show_overlay;
use std::time::Duration;
use tauri::{Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};
use tokio::sync::watch;

pub type Feedback = watch::Sender<u8>;

fn anchor(origin: PhysicalPosition<i32>, area: PhysicalSize<u32>, scale: f64) -> PhysicalPosition<i32> {
    let x = ((f64::from(area.width) - 210.0 * scale) / 2.0).max(0.0);
    let y = (f64::from(area.height) - 136.0 * scale).max(0.0);
    PhysicalPosition::new(origin.x + x.round() as i32, origin.y + y.round() as i32)
}

fn display(win: &WebviewWindow, value: u8) -> tauri::Result<()> {
    if !win.is_visible()? {
        let cursor = win.cursor_position()?;
        if let Some(screen) = win.monitor_from_point(cursor.x, cursor.y)? {
            let area = screen.work_area();
            win.set_position(anchor(area.position, area.size, screen.scale_factor()))?;
            win.set_size(tauri::LogicalSize::new(210., 56.))?;
        }
    }
    win.emit_to("volume", "volume-level", value)?;
    show_overlay(win, true)
}

pub fn start(win: WebviewWindow) -> tauri::Result<()> {
    let (tx, mut rx) = watch::channel(0u8);
    win.manage(tx);
    win.set_ignore_cursor_events(true)?;
    tauri::async_runtime::spawn(async move {
        while rx.changed().await.is_ok() {
            loop {
                let level = *rx.borrow_and_update();
                if let Err(error) = display(&win, level) {
                    let _ = win.emit_to("main", "playback-error", format!("音量提示不可用：{error}"));
                    break;
                }
                if !matches!(tokio::time::timeout(Duration::from_millis(1400), rx.changed()).await, Ok(Ok(()))) {
                    break;
                }
            }
            let _ = show_overlay(&win, false);
        }
    });
    Ok(())
}

#[cfg(test)]
#[test]
fn centered_above_taskbar_on_scaled_secondary_display() {
    assert_eq!(anchor(PhysicalPosition::new(-1920, 40), PhysicalSize::new(1920, 1040), 1.5), PhysicalPosition::new(-1117, 876));
}
