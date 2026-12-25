//! The plugin's error type. It mirrors [`wasm_backend_core::Error`] and adds
//! the Tauri variant, so `?` on a `tauri::Error` keeps working in code that
//! returns this crate's [`Result`].

use serde::{
    Serialize,
    ser::{SerializeStruct, Serializer},
};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Tauri(#[from] tauri::Error),
    /// No module has this name.
    #[error("there is no WASM module named `{0}`")]
    ModuleNotFound(String),
    /// The module is known, but failed to load or was refused (see
    /// [`WasmBackend::inactive`](crate::WasmBackend::inactive)).
    #[error("WASM module `{module}` is not loaded ({message})")]
    NotLoaded { module: String, message: String },
    #[error("WASM module `{module}` has no command `{command}` (it has: {})", .commands.join(", "))]
    CommandNotFound {
        module: String,
        command: String,
        /// The commands it does have.
        commands: Vec<String>,
    },
    #[error("WASM module `{module}` failed to load: {message}")]
    Load { module: String, message: String },
    #[error("invalid arguments for `{command}`: {message}")]
    InvalidArgs { command: String, message: String },
    /// The command ran and returned an error value (e.g. the `err` case of a
    /// WIT `result`, or an Extism plugin error). Serialized as the value
    /// itself, so the frontend receives exactly what the module returned.
    #[error("{}", display_value(.0))]
    Command(serde_json::Value),
    /// The call didn't return: the module trapped (a panic, an uncaught
    /// exception, a timeout, running out of memory), or was reloaded,
    /// disabled or unloaded while it hung.
    #[error("WASM runtime error: {0}")]
    Runtime(String),
    /// The module trapped more often than its `maxRestarts` capability
    /// allows and stays stopped until it is reloaded.
    #[error("WASM module `{module}` was stopped after trapping {traps} times and must be reloaded")]
    Stopped { module: String, traps: u32 },
    /// The module is switched off (`"enabled": false`, or
    /// [`WasmBackend::disable`](crate::WasmBackend::disable)) until it is
    /// enabled.
    #[error("WASM module `{0}` is disabled")]
    Disabled(String),
    /// A module's state could not be read from or written to its store.
    #[error("WASM module state: {0}")]
    State(String),
    #[error("{0}")]
    NotAllowed(String),
    #[error(
        "reentrant call into WASM module `{0}` (a host command called back into the module that invoked it)"
    )]
    Reentrant(String),
    #[error(
        "the `{0}` engine is not enabled; enable the `{0}` cargo feature of tauri-plugin-wasm-backend"
    )]
    EngineDisabled(&'static str),
}

impl Error {
    /// What kind of error it is, as the frontend sees it
    /// (`WasmBackendError.kind`). `None` for [`Error::Command`]: that is the
    /// module's own error value, not one of the backend.
    pub fn kind(&self) -> Option<&'static str> {
        Some(match self {
            Error::Command(_) => return None,
            Error::Io(_) => "io",
            Error::Tauri(_) => "tauri",
            Error::ModuleNotFound(_) => "module-not-found",
            Error::NotLoaded { .. } => "not-loaded",
            Error::CommandNotFound { .. } => "command-not-found",
            Error::Load { .. } => "load",
            Error::InvalidArgs { .. } => "invalid-args",
            Error::Runtime(_) => "runtime",
            Error::Stopped { .. } => "stopped",
            Error::Disabled(_) => "disabled",
            Error::State(_) => "state",
            Error::NotAllowed(_) => "not-allowed",
            Error::Reentrant(_) => "reentrant",
            Error::EngineDisabled(_) => "engine-disabled",
        })
    }
}

impl From<wasm_backend_core::Error> for Error {
    fn from(error: wasm_backend_core::Error) -> Self {
        use wasm_backend_core::Error as Core;
        match error {
            Core::Io(e) => Error::Io(e),
            // `TauriPlatform` only reports `tauri::Error`s.
            Core::Platform(e) => match e.downcast::<tauri::Error>() {
                Ok(e) => Error::Tauri(*e),
                Err(e) => Error::Io(std::io::Error::other(e)),
            },
            Core::ModuleNotFound(m) => Error::ModuleNotFound(m),
            Core::NotLoaded { module, message } => Error::NotLoaded { module, message },
            Core::CommandNotFound {
                module,
                command,
                commands,
            } => Error::CommandNotFound {
                module,
                command,
                commands,
            },
            Core::Load { module, message } => Error::Load { module, message },
            Core::InvalidArgs { command, message } => Error::InvalidArgs { command, message },
            Core::Command(v) => Error::Command(v),
            Core::Runtime(m) => Error::Runtime(m),
            Core::Stopped { module, traps } => Error::Stopped { module, traps },
            Core::Disabled(m) => Error::Disabled(m),
            Core::State(m) => Error::State(m),
            Core::NotAllowed(m) => Error::NotAllowed(m),
            Core::Reentrant(m) => Error::Reentrant(m),
            Core::EngineDisabled(e) => Error::EngineDisabled(e),
        }
    }
}

fn display_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A module's own error value is passed on as it is, like the `Err` of a
/// Rust command. Everything else becomes `{ source, kind, message }`, which
/// `guest-js` turns into a `WasmBackendError`, so the frontend can tell the
/// two apart without parsing messages.
impl Serialize for Error {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match (self, self.kind()) {
            (Error::Command(value), _) => value.serialize(serializer),
            (error, kind) => {
                let mut s = serializer.serialize_struct("Error", 3)?;
                s.serialize_field("source", "wasm-backend")?;
                s.serialize_field("kind", &kind)?;
                s.serialize_field("message", &error.to_string())?;
                s.end()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frontend_can_tell_errors_apart() {
        let json = |e: Error| serde_json::to_value(e).unwrap();
        // What the module returned, whatever it is.
        let own = serde_json::json!({ "code": 7 });
        assert_eq!(json(Error::Command(own.clone())), own);
        assert_eq!(
            json(Error::ModuleNotFound("x".into())),
            serde_json::json!({
                "source": "wasm-backend",
                "kind": "module-not-found",
                "message": "there is no WASM module named `x`"
            })
        );
    }

    #[test]
    fn tauri_errors_convert() {
        // `?` on a `tauri::Error` in a function returning this crate's Result.
        fn f() -> Result<()> {
            Err(tauri::Error::UnknownPath)?
        }
        assert!(matches!(f(), Err(Error::Tauri(_))));
        // Platform errors from the core come back as the Tauri variant.
        let core = wasm_backend_core::Error::platform(tauri::Error::UnknownPath);
        assert!(matches!(Error::from(core), Error::Tauri(_)));
    }
}
