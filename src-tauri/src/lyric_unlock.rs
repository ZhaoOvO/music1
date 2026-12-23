use tauri::{Emitter, Manager, PhysicalPosition, PhysicalSize, State, WebviewWindow};
use tokio::sync::watch;

// A separate hit target keeps the lyrics click-through even during a fast mouse click.
type Hover = watch::Sender<Option<bool>>;
const WIDTH: f64 = 68.0;
const HEIGHT: f64 = 32.0;

#[tauri::command]
pub fn watch_lyric_unlock(window: WebviewWindow, hover: State<'_, Hover>, vertical: Option<bool>) {
    if window.label() == "desktop-lyrics" {
        hover.send_replace(vertical);
    }
}

fn anchor(
    origin: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    cursor: PhysicalPosition<f64>,
    scale: f64,
    vertical: bool,
) -> Option<PhysicalPosition<i32>> {
    let x = cursor.x - f64::from(origin.x);
    let y = cursor.y - f64::from(origin.y);
    if x < 0.0 || x >= f64::from(size.width) || y < 0.0 || y >= f64::from(size.height) {
        return None;
    }
    let (left, top) = if vertical {
        (4.0 * scale, (f64::from(size.height) - HEIGHT * scale) / 2.0)
    } else {
        ((f64::from(size.width) - WIDTH * scale) / 2.0, 6.0 * scale)
    };
    Some(PhysicalPosition::new(origin.x + left.round() as i32, origin.y + top.round() as i32))
}

 pub(super) fn show_overlay(win: &WebviewWindow, show: bool) -> tauri::Result<()> {
    if win.is_visible()? == show {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE};
        // Tauri's show() activates an existing window even if it was created unfocused.
        let hwnd = win.hwnd()?;
        unsafe { let _ = ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE }); }
        Ok(())
    }
    #[cfg(not(windows))]
    if show { win.show() } else { win.hide() }
}

fn update(lyrics: &WebviewWindow, vertical: Option<bool>, button: &mut Option<WebviewWindow>, software: bool) -> tauri::Result<()> {
    let point = match vertical {
        Some(vertical) if lyrics.is_visible()? => anchor(
            lyrics.outer_position()?, lyrics.outer_size()?, lyrics.cursor_position()?,
            lyrics.scale_factor()?, vertical,
        ),
        _ => None,
    };
    let Some(point) = point else {
         if let Some(win) = button {
             show_overlay(win, false)?;
        }
        return Ok(());
    };
    let win = match button {
        Some(win) => win,
        None => button.insert(crate::rendering(tauri::WebviewWindowBuilder::new(lyrics.app_handle(), "lyric-unlock", tauri::WebviewUrl::default()), software)
            .title("Music1 · 解锁歌词").inner_size(WIDTH, HEIGHT).visible(false).focused(false).focusable(false)
            .always_on_top(true).skip_taskbar(true).decorations(false).transparent(true)
            .resizable(false).shadow(false).build()?),
    };
     // Windows applies the system minimum size at creation, before removing the frame.
     if !win.is_visible()? { win.set_size(tauri::LogicalSize::new(WIDTH, HEIGHT))?; }
     if win.outer_position()? != point { win.set_position(point)?; }
     show_overlay(win, true)
}

pub fn start(lyrics: WebviewWindow, software: bool) {
    let (tx, mut rx) = watch::channel(None::<bool>);
    lyrics.manage(tx);
    tauri::async_runtime::spawn(async move {
        let mut button = None;
        loop {
            let vertical = *rx.borrow_and_update();
            if let Err(error) = update(&lyrics, vertical, &mut button, software) {
                 if let Some(win) = &button { let _ = show_overlay(win, false); }
                let _ = lyrics.emit_to("main", "playback-error", format!("快捷解锁不可用，请用播放栏或托盘解锁：{error}"));
            } else if vertical.is_some() {
                match tokio::time::timeout(std::time::Duration::from_millis(80), rx.changed()).await {
                    Ok(Err(_)) => break,
                    _ => continue,
                }
            }
            if rx.changed().await.is_err() { break; }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlock_stays_inside_the_overlay_on_a_scaled_secondary_screen() {
        let target = |x, y, vertical| anchor(PhysicalPosition::new(-1200, 40), PhysicalSize::new(255, 960), PhysicalPosition::new(x, y), 1.5, vertical);
        assert_eq!(target(-1200.0, 40.0, true), Some(PhysicalPosition::new(-1194, 496)));
        assert_eq!(target(-946.0, 999.0, false), Some(PhysicalPosition::new(-1123, 49)));
        assert_eq!(target(-945.0, 60.0, true), None);
        assert_eq!(target(-946.0, 1000.0, false), None);
        assert_eq!(target(-1200.1, 40.0, true), None);
    }
}
