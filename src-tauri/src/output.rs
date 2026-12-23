use crate::{AppState, CmdResult};
use music_audio::{AudioEngine, OutputDevice, OutputPreference, OutputSelection};
use serde::Serialize;
use tauri::State;

#[derive(Serialize)]
pub(super) struct Outputs {
    #[serde(flatten)]
    route: OutputSelection,
    devices: Vec<OutputDevice>,
}

async fn outputs(audio: AudioEngine, select: Option<OutputPreference>) -> CmdResult<Outputs> {
    tokio::task::spawn_blocking(move || {
        let devices = AudioEngine::output_devices().map_err(|e| e.to_string())?;
        let route = audio.output_selection(select).map_err(|e| e.to_string())?;
        Ok(Outputs { route, devices })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn list_outputs(state: State<'_, AppState>) -> CmdResult<Outputs> {
    outputs(state.agg.audio.clone(), None).await
}

#[tauri::command]
pub(super) async fn set_output(
    state: State<'_, AppState>,
    preference: OutputPreference,
) -> CmdResult<Outputs> {
    outputs(state.agg.audio.clone(), Some(preference)).await
}
