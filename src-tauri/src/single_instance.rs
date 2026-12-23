use std::os::windows::io::{FromRawHandle, OwnedHandle};
use tauri::Manager;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS},
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION},
    },
};

pub(super) fn lock_machine(app: &tauri::App) {
    // The Tauri activation window is session-local; the mutex also covers other logins.
    let name: Vec<u16> = format!("Global\\{}-instance", app.config().identifier)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let (message, icon, code) = unsafe {
        match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(handle) => {
                let already_running = GetLastError() == ERROR_ALREADY_EXISTS;
                let handle = OwnedHandle::from_raw_handle(handle.0);
                if !already_running {
                    app.manage(handle);
                    return;
                }
                drop(handle);
                (w!("Music1 已在另一个 Windows 登录会话运行，请切回该会话。"), MB_ICONINFORMATION, 0)
            }
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => (
                w!("Music1 的启动锁无法访问。若程序已在另一个 Windows 登录会话运行，请切回该会话。"),
                MB_ICONINFORMATION,
                0,
            ),
            Err(_) => (w!("无法获取 Music1 启动锁，请退出其他实例后重试。"), MB_ICONERROR, 1),
        }
    };
    unsafe { MessageBoxW(None, message, w!("Music1"), icon) };
    std::process::exit(code);
}
