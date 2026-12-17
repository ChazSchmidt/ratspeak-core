//! Drives commands through the host's by-name dispatcher, the boundary every
//! app crosses, and shapes results the way the WebView sees them.

use std::sync::{Arc, OnceLock};

use ratspeak_host::{Reply, dispatch, state::AppState};
use serde_json::{Value, json};

// Process-wide like Tauri's async runtime, so command-spawned tasks keep
// running and dropping a fixture inside an async test cannot panic.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| tokio::runtime::Runtime::new().expect("test runtime"))
}

/// Usable from sync and async tests: the call runs on the shared runtime from
/// a scoped thread.
pub fn invoke(state: &Arc<AppState>, name: &str, args: Value) -> Result<Value, Value> {
    let state = Arc::clone(state);
    std::thread::scope(|scope| {
        scope
            .spawn(|| runtime().block_on(dispatch(state, name, args)))
            .join()
            .expect("command panicked")
    })
    .map(|reply| match reply {
        Reply::Json(value) | Reply::Held(value, _) => value,
        Reply::Binary(bytes) => Value::from(bytes),
    })
    .map_err(|error| json!({ "code": error.code, "message": error.message }))
}
