//! Every function `wit/world.wit` exports is a command of this module.
//!
//! Edit this file while the app runs: the module is rebuilt and swapped in,
//! without recompiling or restarting the app.

wit_bindgen::generate!({ generate_all });

use tauri::backend::host::{self, LogLevel};

struct Module;

impl Guest for Module {
    fn greet(name: String) -> String {
        host::log(LogLevel::Info, &format!("greeting {name}"));
        // Allowed by `events.emit` in the module's capabilities.
        let payload = serde_json::json!({ "name": name }).to_string();
        let _ = host::emit("{{name}}://greeted", &payload);
        format!("Hello, {name}, from WebAssembly!")
    }

    /// An `Err` rejects the frontend's promise.
    fn divide(a: f64, b: f64) -> Result<f64, String> {
        if b == 0.0 {
            return Err("division by zero".into());
        }
        Ok(a / b)
    }
}

export!(Module);
