//! Run backend logic as WebAssembly inside a Tauri app.
//!
//! Backend modules are hot-reloadable, sandboxed WASM binaries that are
//! called from the frontend the same way Rust commands are, can emit and
//! listen to events, and can call back into the app through host commands,
//! all restricted by capabilities. Two engines are supported:
//!
//! - **WIT components** (`component` feature), run by wasmtime. Exported
//!   functions are commands; arguments are mapped by parameter name.
//! - **Extism plugins** (`extism` feature), for toolchains that don't target
//!   the component model yet. Exported functions are commands taking and
//!   returning JSON.
//!
//! The engines, capabilities, registry and hot reload live in the
//! framework-agnostic [`wasm_backend_core`] crate (re-exported here), so the
//! same modules can also be hosted by other Rust apps (e.g. GPUI). This
//! crate adds the Tauri glue: the plugin, IPC commands, permissions and the
//! [`TauriPlatform`].
//!
//! ```no_run
//! use tauri_plugin_wasm_backend::{Builder, Capabilities, ModuleConfig};
//!
//! let plugin: tauri::plugin::TauriPlugin<tauri::Wry, _> = Builder::new()
//!     // A function of the app that modules may call.
//!     .host_command("app_version", |ctx, _args: ()| {
//!         Ok::<_, String>(ctx.app.package_info().version.to_string())
//!     })
//!     // The module built from `wasm/greeter`, and all it may do.
//!     .module(
//!         "greeter",
//!         ModuleConfig::default().capabilities(
//!             Capabilities::default()
//!                 .allow_emit("greeter://*")
//!                 .allow_host_command("app_version"),
//!         ),
//!     )
//!     .build();
//! // tauri::Builder::default().plugin(plugin)
//! ```
//!
//! Modules can be configured in `tauri.conf.json` (`plugins.wasm-backend`)
//! instead; host commands are always registered here. See the README for
//! the whole way from an empty app to a hot-reloading module.

use std::{collections::HashMap, fmt::Display, path::PathBuf, sync::Arc};

use serde::{Serialize, de::DeserializeOwned};
use tauri::{AppHandle, Manager, Runtime, Wry, plugin::TauriPlugin};
use wasm_backend_core::{
    Backend, BaseDir, HostCall, HostCommandFn, LoadGate, TypeScriptOptions, resolve_dir,
};

mod backend;
mod commands;
mod disabled;
mod error;

pub use backend::{HostCallContext, TauriPlatform, WasmBackend};
pub use commands::{InvokeScope, ModuleScope};
pub use error::{Error, Result};
pub use wasm_backend_core::{
    self, Capabilities, CommandInfo, Config, EVENT_MODULE_ERROR, EVENT_MODULE_LOADED,
    EVENT_MODULE_RELOADED, EVENT_MODULE_TRAPPED, EVENT_MODULE_UNLOADED, EngineKind,
    EventCapabilities, ExternalConfig, ExternalPluginConfig, FileStateStore, InactiveModule,
    InactiveReason, Limits, LoadRequest, ModuleConfig, ModuleError, ModuleInfo, ModuleTrap,
    ParamInfo, Preopen, StateStore, WasiCapabilities,
};

/// Extensions to [`tauri::App`], [`tauri::AppHandle`] and [`tauri::Window`]
/// to access the WASM backend.
pub trait WasmBackendExt<R: Runtime> {
    fn wasm_backend(&self) -> &WasmBackend<R>;
}

impl<R: Runtime, T: Manager<R>> WasmBackendExt<R> for T {
    fn wasm_backend(&self) -> &WasmBackend<R> {
        self.state::<WasmBackend<R>>().inner()
    }
}

/// Builds the plugin. Configuration from `plugins.wasm-backend` in
/// `tauri.conf.json` is merged with the configuration given here. Where both
/// set something, this wins: per module name, per limit, and as a whole for
/// everything else.
pub struct Builder<R: Runtime = Wry> {
    config: Config,
    limits: Option<Limits>,
    host_commands: HashMap<String, HostCommandFn<TauriPlatform<R>>>,
    typescript_out_dir: Option<PathBuf>,
    load_gate: Option<LoadGate<TauriPlatform<R>>>,
    state_store: Option<Box<dyn StateStore>>,
    remember_disabled: bool,
    disabled_file: Option<PathBuf>,
}

/// Where module state is kept when nothing else is configured.
const DEFAULT_STATE_DIR: &str = "$APPDATA/wasm-backend/state";

/// Where the names of disabled modules are kept when nothing else is
/// configured.
const DEFAULT_DISABLED_FILE: &str = "$APPDATA/wasm-backend/disabled.json";

/// A boxed [`StateStore`], so the builder can hold any.
struct BoxedStateStore(Box<dyn StateStore>);

impl StateStore for BoxedStateStore {
    fn load(
        &self,
        module: &str,
    ) -> std::result::Result<std::collections::BTreeMap<String, String>, String> {
        self.0.load(module)
    }

    fn save(
        &self,
        module: &str,
        state: &std::collections::BTreeMap<String, String>,
    ) -> std::result::Result<(), String> {
        self.0.save(module, state)
    }
}

impl<R: Runtime> Default for Builder<R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: Runtime> Builder<R> {
    pub fn new() -> Self {
        Self {
            config: Config::default(),
            limits: None,
            host_commands: HashMap::new(),
            typescript_out_dir: None,
            load_gate: None,
            state_store: None,
            remember_disabled: false,
            disabled_file: None,
        }
    }

    /// Register a module, usually with its capabilities:
    ///
    /// ```
    /// use tauri_plugin_wasm_backend::{Builder, Capabilities, ModuleConfig};
    ///
    /// let builder = Builder::<tauri::Wry>::new().module(
    ///     "greeter",
    ///     ModuleConfig::default()
    ///         .capabilities(Capabilities::default().allow_emit("greeter://*")),
    /// );
    /// ```
    ///
    /// A module without a path is loaded from where `wasm-backend build`
    /// puts it: `../wasm/dist/<name>.wasm` (seen from `src-tauri`) in debug
    /// builds, and `wasm/<name>.wasm` in the bundled resources in release
    /// builds. That is also the case in `tauri.conf.json`.
    pub fn module(mut self, name: impl Into<String>, config: ModuleConfig) -> Self {
        self.config.modules.insert(name.into(), config);
        self
    }

    /// Load third-party plugins from a directory:
    /// `ExternalConfig::new("$APPDATA/plugins")`, with the capabilities
    /// every plugin gets, `allow` and `deny` lists of plugin names, and
    /// settings for single plugins.
    pub fn external(mut self, config: ExternalConfig) -> Self {
        self.config.external = Some(config);
        self
    }

    /// Resource limits (memory, time per call, restarts) for every module
    /// that doesn't set its own in its capabilities: app modules, external
    /// plugins and modules loaded at runtime alike. External plugins get
    /// [`Limits::EXTERNAL`] for what is set nowhere.
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = Some(limits);
        self
    }

    /// Enable or disable hot reload (default: enabled in debug builds).
    pub fn hot_reload(mut self, enabled: bool) -> Self {
        self.config.hot_reload = Some(enabled);
        self
    }

    /// In debug builds, write TypeScript bindings for every module to
    /// `<dir>/<module>.ts` whenever it is loaded or reloaded. Relative paths
    /// are resolved against the current directory (`src-tauri` under
    /// `tauri dev`).
    pub fn typescript_out_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.typescript_out_dir = Some(dir.into());
        self
    }

    /// Register a host command: a function of the app that modules can call, if their
    /// capabilities allow it: through the host `invoke` function, or as a
    /// typed function a WIT module imports (checked when it loads; see the
    /// README). Arguments are deserialized from JSON, like Tauri command
    /// arguments, and the result is serialized to JSON. Names match across
    /// `snake_case`, `kebab-case` and `camelCase`.
    pub fn host_command<A, T, E, F>(mut self, name: impl Into<String>, f: F) -> Self
    where
        A: DeserializeOwned,
        T: Serialize,
        E: Display,
        F: Fn(HostCallContext<R>, A) -> std::result::Result<T, E> + Send + Sync + 'static,
    {
        let name = name.into();
        let f = wasm_backend_core::host_command_fn(
            name.clone(),
            move |call: HostCall<'_, TauriPlatform<R>>, args: A| {
                f(
                    HostCallContext {
                        app: call.platform.app().clone(),
                        module: call.module.to_string(),
                    },
                    args,
                )
            },
        );
        self.host_commands.insert(name, f);
        self
    }

    /// Keep modules that were switched off with [`WasmBackend::disable`]
    /// (`disableModule` in the frontend) switched off the next time the app
    /// starts, until they are enabled again. Off by default: the plugin
    /// then keeps nothing between runs, and the app decides what a new run
    /// starts with.
    ///
    /// The names are kept in `$APPDATA/wasm-backend/disabled.json` (see
    /// [`Builder::disabled_file`]). A name in it wins over `"enabled":
    /// true` in the module's configuration.
    pub fn remember_disabled(mut self, enabled: bool) -> Self {
        self.remember_disabled = enabled;
        self
    }

    /// The file [`Builder::remember_disabled`] keeps the names of disabled
    /// modules in. May start with `$APPDATA` and the like; relative paths
    /// are resolved against the app data directory.
    pub fn disabled_file(mut self, file: impl Into<PathBuf>) -> Self {
        self.disabled_file = Some(file.into());
        self
    }

    /// Keep module state (what modules store through `tauri:backend/state`)
    /// in `dir`, one JSON file per module. May start with `$APPDATA` and the
    /// like; relative paths are resolved against the app data directory.
    /// Defaults to `$APPDATA/wasm-backend/state`.
    pub fn state_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config.state_dir = Some(dir.into());
        self
    }

    /// Keep module state in a store of your own (a database, say) instead
    /// of files in the state directory.
    pub fn state_store(mut self, store: impl StateStore) -> Self {
        self.state_store = Some(Box::new(store));
        self
    }

    /// Ask `gate` before any module is loaded or reloaded: app modules,
    /// external plugins and [`WasmBackend::load`] alike. It sees the
    /// module's name, path, capabilities and the SHA-256 of its bytes (see
    /// [`LoadRequest`]) before any of it is compiled; returning
    /// `Err(reason)` refuses the load.
    ///
    /// Use it to decide which third-party plugins run, e.g. by checking
    /// [`LoadRequest::sha256`] against the plugins the user approved. The
    /// same file may be asked about more than once, so remember the answer.
    pub fn load_gate<F>(mut self, gate: F) -> Self
    where
        F: Fn(&AppHandle<R>, &LoadRequest<'_>) -> std::result::Result<(), String>
            + Send
            + Sync
            + 'static,
    {
        self.load_gate = Some(Arc::new(move |platform: &TauriPlatform<R>, request| {
            gate(platform.app(), request)
        }));
        self
    }

    pub fn build(self) -> TauriPlugin<R, Option<Config>> {
        let Builder {
            config: builder_config,
            limits,
            host_commands,
            typescript_out_dir,
            load_gate,
            state_store,
            remember_disabled,
            disabled_file,
        } = self;
        tauri::plugin::Builder::<R, Option<Config>>::new("wasm-backend")
            .invoke_handler(tauri::generate_handler![
                commands::invoke,
                commands::list_modules,
                commands::list_inactive_modules,
                commands::reload_module,
                commands::enable_module,
                commands::disable_module,
                commands::typescript,
            ])
            .setup(move |app, api| {
                let mut config = api.config().clone().unwrap_or_default();
                config.modules.extend(builder_config.modules);
                for (name, module) in &mut config.modules {
                    use_default_paths(name, module);
                }
                if builder_config.external.is_some() {
                    config.external = builder_config.external;
                }
                if builder_config.hot_reload.is_some() {
                    config.hot_reload = builder_config.hot_reload;
                }
                if builder_config.state_dir.is_some() {
                    config.state_dir = builder_config.state_dir;
                }
                if let Some(limits) = limits {
                    config.limits = merge_limits(limits, config.limits);
                }
                let hot_reload = config.hot_reload.unwrap_or(cfg!(debug_assertions));
                if hot_reload && !cfg!(feature = "hot-reload") {
                    log::warn!(
                        "hot reload requested but the `hot-reload` feature of tauri-plugin-wasm-backend is disabled"
                    );
                }

                let typescript_dir = typescript_out_dir
                    .or(config.typescript_out_dir.clone())
                    .filter(|_| cfg!(debug_assertions))
                    .map(|d| std::env::current_dir().map(|c| c.join(d)))
                    .transpose()?;
                let platform = TauriPlatform::new(app.clone());
                let remembered = if remember_disabled {
                    let file = disabled_file.unwrap_or_else(|| DEFAULT_DISABLED_FILE.into());
                    let file = resolve_dir(&platform, &file, BaseDir::AppData)?;
                    Some(Arc::new(disabled::Disabled::open(file)))
                } else {
                    None
                };
                // What was switched off in an earlier run starts switched
                // off: an app module by its own configuration, an external
                // plugin by the settings for that plugin.
                for name in remembered.iter().flat_map(|r| r.names()) {
                    if let Some(module) = config.modules.get_mut(&name) {
                        module.enabled = Some(false);
                    }
                    if let Some(external) = &mut config.external {
                        external.plugins.entry(name).or_default().enabled = Some(false);
                    }
                }
                let state_store = match state_store {
                    Some(store) => store,
                    None => {
                        let dir = config
                            .state_dir
                            .clone()
                            .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_DIR));
                        Box::new(FileStateStore::new(resolve_dir(
                            &platform,
                            &dir,
                            BaseDir::AppData,
                        )?))
                    }
                };
                let mut core = Backend::builder(platform)
                    .state_store(BoxedStateStore(state_store))
                    // Decide dev vs release paths with this crate's profile, as before.
                    .dev(cfg!(debug_assertions))
                    .hot_reload(hot_reload)
                    .external(config.external.clone())
                    .limits(config.limits.clone())
                    .typescript_out_dir(typescript_dir)
                    .typescript_options(TypeScriptOptions {
                        generator: "tauri-plugin-wasm-backend".into(),
                        api_module: "tauri-plugin-wasm-backend-api".into(),
                    });
                for (name, f) in host_commands {
                    core = core.host_command_fn(name, f);
                }
                if let Some(gate) = load_gate {
                    core = core.load_gate(move |platform, request| gate(platform, request));
                }
                let backend = WasmBackend(core.build()?, remembered);
                // Managed before modules load so host commands and event
                // handlers they trigger can reach it.
                app.manage(backend.clone());
                backend.core().load_all(config.modules);
                Ok(())
            })
            .build()
    }
}

/// Where a module without a configured path is: the layout `wasm-backend
/// build` and the README's `bundle.resources` entry produce.
fn use_default_paths(name: &str, module: &mut ModuleConfig) {
    if module.bytes.is_some() || module.path.is_some() {
        return;
    }
    module.path = Some(format!("wasm/{name}.wasm").into());
    if module.dev_path.is_none() {
        module.dev_path = Some(format!("../wasm/dist/{name}.wasm").into());
    }
}

/// The limits set in `first`, and those of `second` for the others.
fn merge_limits(first: Limits, second: Limits) -> Limits {
    Limits {
        memory_limit_mb: first.memory_limit_mb.or(second.memory_limit_mb),
        timeout_ms: first.timeout_ms.or(second.timeout_ms),
        max_restarts: first.max_restarts.or(second.max_restarts),
    }
}

/// Initializes the plugin with the configuration from `tauri.conf.json`.
pub fn init<R: Runtime>() -> TauriPlugin<R, Option<Config>> {
    Builder::new().build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_without_a_path_use_the_conventional_one() {
        let paths = |mut module: ModuleConfig| {
            use_default_paths("greeter", &mut module);
            let path = |dev| module.configured_path(dev).map(|p| p.to_path_buf());
            (path(true), path(false))
        };
        let some = |p: &str| Some(PathBuf::from(p));
        let conventional = some("wasm/greeter.wasm");
        assert_eq!(
            paths(ModuleConfig::default()),
            (some("../wasm/dist/greeter.wasm"), conventional.clone())
        );
        assert_eq!(
            paths(ModuleConfig::default().dev_path("out/g.wasm")),
            (some("out/g.wasm"), conventional)
        );
        // A configured path is used in both, as it always was.
        assert_eq!(
            paths(ModuleConfig::from_path("g.wasm")),
            (some("g.wasm"), some("g.wasm"))
        );
        assert_eq!(paths(ModuleConfig::from_bytes(*b"x")), (None, None));
    }

    #[test]
    fn limits_from_both_places_are_combined() {
        let code = Limits::default().timeout_ms(1000);
        let file = Limits::default().timeout_ms(5).memory_limit_mb(64);
        assert_eq!(
            merge_limits(code, file),
            Limits::default().timeout_ms(1000).memory_limit_mb(64)
        );
    }

    /// The WIT package shipped to guests (repository root, npm package) must
    /// match the one the engine is compiled against.
    #[test]
    fn wit_in_sync() {
        assert_eq!(
            include_str!("../wit/backend.wit"),
            wasm_backend_core::WIT,
            "wit/backend.wit differs from the `wasm-backend-core` dependency's (rust-wasm-core-interchange: crates/wasm-backend-core/wit/backend.wit)"
        );
    }
}
