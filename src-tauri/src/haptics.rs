//! iOS: the page's haptic feedback, played by the app's Swift
//! `RatspeakHaptics`; Android's window plays its own.

use ratspeak_shell::ShellError;

const KINDS: [&str; 7] = [
    "light",
    "medium",
    "heavy",
    "success",
    "warning",
    "error",
    "selection",
];

#[tauri::command]
pub async fn haptic(app: tauri::AppHandle, kind: String) -> Result<(), ShellError> {
    if !KINDS.contains(&kind.as_str()) {
        return Err(ShellError::bad_request("Unknown haptic"));
    }
    app.run_on_main_thread(move || ratspeak_shell::ios_host::haptic(&kind))
        .map_err(|_| ShellError::internal("Haptics are unavailable"))
}
