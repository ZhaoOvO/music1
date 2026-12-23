use super::{AppState, CmdResult};
use music_storage::network::Settings;
use std::time::{Duration, Instant};
use tauri::State;

#[tauri::command]
pub fn get_network_settings(state: State<'_, AppState>) -> (Settings, Option<&'static str>) {
    Settings::current(&state.agg.storage)
}

#[tauri::command]
pub fn save_network_settings(
    state: State<'_, AppState>,
    settings: Settings,
    password: Option<String>,
) -> CmdResult<Settings> {
    settings
        .save(&state.agg.storage, password.as_deref())
        .map_err(str::to_owned)
}

#[tauri::command]
pub async fn test_network_connection(
    state: State<'_, AppState>,
    settings: Settings,
    password: Option<String>,
) -> CmdResult<u64> {
    let client = settings
        .preview(&state.agg.storage, password.as_deref())?
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| "无法创建测试连接。")?;
    let start = Instant::now();
    let response = client
        .get("https://music.163.com/")
        .send()
        .await
        .map_err(|err| {
            if err.is_timeout() {
                "连接超时，请检查网络和代理地址。"
            } else {
                "无法连接到网易云音乐，请检查网络、代理类型和登录信息。"
            }
        })?;
    if !response.status().is_success() {
        return Err(format!("连接测试失败，HTTP {}。", response.status().as_u16()));
    }
    Ok(start.elapsed().as_millis() as u64)
}
