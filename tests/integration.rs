//! End-to-end tests running real WASM modules inside a mock Tauri app.
//!
//! The guest fixtures in `tests/fixtures` are built on demand, which needs
//! the `wasm32-wasip2` and `wasm32-unknown-unknown` Rust targets.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};

use serde_json::{Value, json};
use tauri::{Listener, Manager, test::MockRuntime};
use tauri_plugin_wasm_backend::{
    Builder, Capabilities, EngineKind, Error, ExternalConfig, ExternalPluginConfig, InactiveReason,
    Limits, ModuleConfig, WasmBackend, WasmBackendExt,
};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Build a fixture crate (once per test run) and return the `.wasm` path.
fn fixture(name: &str, target: &str) -> PathBuf {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = root().join("tests/fixtures").join(name);
    let target_dir = root().join("target/fixtures");
    let out = target_dir
        .join(target)
        .join("release")
        .join(format!("{}.wasm", name.replace('-', "_")));
    static BUILT: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut built = BUILT.lock().unwrap();
    if !built.contains(&name.to_string()) {
        // Component guests import the plugin's WIT package.
        let deps = dir.join("wit/deps/tauri-backend");
        if dir.join("wit").exists() {
            std::fs::create_dir_all(&deps).unwrap();
            std::fs::copy(root().join("wit/backend.wit"), deps.join("backend.wit")).unwrap();
        }
        let status = Command::new(env!("CARGO"))
            .args(["build", "--release", "--target", target, "--manifest-path"])
            .arg(dir.join("Cargo.toml"))
            .env("CARGO_TARGET_DIR", &target_dir)
            .status()
            .expect("failed to run cargo");
        assert!(status.success(), "failed to build fixture {name}");
        built.push(name.to_string());
    }
    out
}

fn component() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| fixture("component-guest", "wasm32-wasip2"))
        .clone()
}

fn extism() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| fixture("extism-guest", "wasm32-unknown-unknown"))
        .clone()
}

fn typed() -> PathBuf {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| fixture("typed-guest", "wasm32-wasip2"))
        .clone()
}

fn caps() -> Capabilities {
    Capabilities::default()
        .allow_emit("test://*")
        .allow_host_command("echo")
        .allow_host_command("app_version")
        .allow_host_command("reenter")
        .allow_host_command("list")
        .listen("app://ping")
}

fn app(builder: Builder<MockRuntime>) -> tauri::App<MockRuntime> {
    tauri::test::mock_builder()
        .plugin(
            builder
                .host_command("echo", |ctx, args: Value| {
                    Ok::<_, String>(json!({ "module": ctx.module, "args": args }))
                })
                .host_command("reenter", |ctx, _: Value| {
                    ctx.app
                        .wasm_backend()
                        .invoke(&ctx.module, "count", Value::Null)
                        .map_err(|e| e.to_string())
                })
                // Reads the registry while the calling module is running.
                .host_command("list", |ctx, _: Value| {
                    let b = ctx.app.wasm_backend();
                    let names: Vec<String> = b.modules().into_iter().map(|m| m.name).collect();
                    let info = b.module(&ctx.module).map_err(|e| e.to_string())?;
                    let ts = b.typescript(&ctx.module).map_err(|e| e.to_string())?;
                    Ok::<_, String>(
                        json!({ "names": names, "self": info.name, "ts": !ts.is_empty() }),
                    )
                })
                .host_command("secret", |_, _: ()| Ok::<_, String>("nope"))
                .host_command("app_version", |_, _: ()| Ok::<_, String>("1.0.0"))
                .build(),
        )
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .expect("failed to build app")
}

fn backend(app: &tauri::App<MockRuntime>) -> WasmBackend<MockRuntime> {
    app.wasm_backend().clone()
}

fn wait_for<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(30))
        .expect("timed out waiting for event")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = root().join("target/test-tmp").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn component_commands_and_types() {
    let app = app(Builder::new().module(
        "fixture",
        ModuleConfig::from_path(component()).capabilities(caps()),
    ));
    let b = backend(&app);

    let info = b.module("fixture").unwrap();
    assert_eq!(info.engine, EngineKind::Component);
    let names: Vec<_> = info.commands.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"greet"), "{names:?}");
    assert!(names.contains(&"math.double"), "{names:?}");

    assert_eq!(
        b.invoke("fixture", "greet", json!({ "name": "Tauri" }))
            .unwrap(),
        json!("Hello, Tauri!")
    );
    assert_eq!(
        b.invoke("fixture", "add", json!({ "a": 2, "b": 40 }))
            .unwrap(),
        json!(42)
    );
    // Interface exports, and any naming convention for commands.
    assert_eq!(
        b.invoke("fixture", "math.double", json!({ "x": 21 }))
            .unwrap(),
        json!(42)
    );
    assert_eq!(
        b.invoke("fixture", "perms_of", json!({ "p": ["write", "read"] }))
            .unwrap(),
        json!(["read", "write"])
    );
    assert_eq!(
        b.invoke("fixture", "permsOf", json!({ "p": { "read": true } }))
            .unwrap(),
        json!(["read"])
    );

    // Records use camelCase keys; options are null; result<T, E> resolves or rejects.
    assert_eq!(
        b.invoke(
            "fixture",
            "describe",
            json!({ "person": { "name": "Ada", "ageYears": 36 } })
        )
        .unwrap(),
        json!({ "name": "Ada", "ageYears": 36, "nickname": "ada" })
    );
    match b.invoke(
        "fixture",
        "describe",
        json!({ "person": { "name": "Old", "age_years": 200, "nickname": null } }),
    ) {
        Err(Error::Command(v)) => assert_eq!(v, json!("Old is too old")),
        other => panic!("expected command error, got {other:?}"),
    }

    // Variants, enums and tuples.
    assert_eq!(
        b.invoke(
            "fixture",
            "area",
            json!({ "shape": { "tag": "square", "val": 3.0 } })
        )
        .unwrap(),
        json!(9.0)
    );
    assert_eq!(
        b.invoke("fixture", "area", json!({ "shape": { "square": 2.0 } }))
            .unwrap(),
        json!(4.0)
    );
    assert_eq!(
        b.invoke("fixture", "area", json!({ "shape": "point" }))
            .unwrap(),
        json!(0.0)
    );
    assert_eq!(
        b.invoke("fixture", "flip", json!({ "mood": "happy" }))
            .unwrap(),
        json!("sad")
    );
    assert_eq!(
        b.invoke("fixture", "swap", json!({ "t": [7, "x"] }))
            .unwrap(),
        json!(["x", 7])
    );

    // Typed helper.
    let sum: i32 = b.call("fixture", "add", json!({ "a": 1, "b": 2 })).unwrap();
    assert_eq!(sum, 3);
    let sum: i32 =
        tauri::async_runtime::block_on(b.call_async("fixture", "add", json!({ "a": 2, "b": 2 })))
            .unwrap();
    assert_eq!(sum, 4);

    // Errors.
    assert!(matches!(
        b.invoke("fixture", "nope", Value::Null),
        Err(Error::CommandNotFound { .. })
    ));
    assert!(matches!(
        b.invoke("fixture", "add", json!({ "a": 1 })),
        Err(Error::InvalidArgs { .. })
    ));
    assert!(matches!(
        b.invoke("fixture", "add", json!({ "a": "1", "b": 2 })),
        Err(Error::InvalidArgs { .. })
    ));
    assert!(matches!(
        b.invoke("missing", "add", Value::Null),
        Err(Error::ModuleNotFound(_))
    ));

    // TypeScript bindings.
    let ts = b.typescript("fixture").unwrap();
    assert!(
        ts.contains("greet: (name: string): Promise<string>"),
        "{ts}"
    );
    assert!(
        ts.contains("describe: (person: { name: string; ageYears: number; nickname?: string | null }): Promise<{ name: string; ageYears: number; nickname?: string | null }>"),
        "{ts}"
    );
    assert!(
        ts.contains("mathDouble: (x: number): Promise<number>"),
        "{ts}"
    );
}

#[test]
fn component_state_traps_and_timeouts() {
    let app = app(Builder::new().module(
        "fixture",
        ModuleConfig::from_path(component()).capabilities(caps().timeout_ms(200)),
    ));
    let b = backend(&app);

    // State persists between calls.
    assert_eq!(b.invoke("fixture", "count", Value::Null).unwrap(), json!(1));
    assert_eq!(b.invoke("fixture", "count", Value::Null).unwrap(), json!(2));

    // A trap is reported and the instance is recreated (state reset).
    assert!(matches!(
        b.invoke("fixture", "crash", Value::Null),
        Err(Error::Runtime(_))
    ));
    assert_eq!(b.invoke("fixture", "count", Value::Null).unwrap(), json!(1));

    // Infinite loops are interrupted.
    let started = std::time::Instant::now();
    match b.invoke("fixture", "spin", Value::Null) {
        Err(Error::Runtime(msg)) => assert!(msg.contains("timed out"), "{msg}"),
        other => panic!("expected timeout, got {other:?}"),
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        b.invoke("fixture", "add", json!({ "a": 1, "b": 1 }))
            .unwrap(),
        json!(2)
    );
}

/// Shared checks for the host API (events, host commands, capabilities).
fn check_host_api(
    b: &WasmBackend<MockRuntime>,
    app: &tauri::App<MockRuntime>,
    module: &str,
    extism: bool,
) {
    let emit = |event: &str, payload: Value| {
        if extism {
            b.invoke(
                module,
                "emit_event",
                json!({ "event": event, "payload": payload }),
            )
        } else {
            b.invoke(
                module,
                "emit-event",
                json!({ "name": event, "payload": payload.to_string() }),
            )
        }
    };
    let call_host = |command: &str, args: Value| {
        if extism {
            b.invoke(
                module,
                "call_host",
                json!({ "command": command, "args": args }),
            )
        } else {
            b.invoke(
                module,
                "call-host",
                json!({ "command": command, "args": args.to_string() }),
            )
            .map(|v| serde_json::from_str(v.as_str().unwrap()).unwrap())
        }
    };

    // Emitting an allowed event reaches app listeners.
    let (tx, rx) = mpsc::channel();
    app.listen_any("test://hello", move |e| {
        tx.send(e.payload().to_string()).unwrap();
    });
    emit("test://hello", json!({ "n": 1 })).unwrap();
    assert_eq!(wait_for(&rx), r#"{"n":1}"#);

    // Emitting a disallowed event is rejected.
    let err = emit("other://hello", json!(null)).unwrap_err().to_string();
    assert!(err.contains("not allowed to emit"), "{err}");

    // Host commands receive the calling module's name.
    assert_eq!(
        call_host("echo", json!({ "x": 1 })).unwrap(),
        json!({ "module": module, "args": { "x": 1 } })
    );
    let err = call_host("secret", json!(null)).unwrap_err().to_string();
    assert!(err.contains("not allowed to invoke"), "{err}");

    // Host command names match across naming conventions, like module commands.
    assert_eq!(
        call_host("appVersion", json!(null)).unwrap(),
        json!("1.0.0")
    );
    assert_eq!(
        call_host("app-version", json!(null)).unwrap(),
        json!("1.0.0")
    );

    // Host commands can inspect the registry while the module is running.
    assert_eq!(
        call_host("list", json!(null)).unwrap(),
        json!({ "names": [module], "self": module, "ts": true })
    );

    // Calling back into the same module is detected instead of deadlocking.
    let err = call_host("reenter", json!(null)).unwrap_err().to_string();
    assert!(err.contains("reentrant"), "{err}");

    // Subscribed app events are delivered to the module.
    use tauri::Emitter;
    app.emit("app://ping", json!({ "hello": "module" }))
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let last = b.invoke(module, "last_event", Value::Null).unwrap();
        if !last.is_null() {
            if extism {
                assert_eq!(
                    last,
                    json!({ "event": "app://ping", "payload": { "hello": "module" } })
                );
            } else {
                assert_eq!(last, json!(r#"app://ping:{"hello":"module"}"#));
            }
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "event was not delivered"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn component_host_api() {
    let app = app(Builder::new().module(
        "fixture",
        ModuleConfig::from_path(component()).capabilities(caps()),
    ));
    check_host_api(&backend(&app), &app, "fixture", false);
}

#[test]
fn extism_host_api() {
    let app = app(Builder::new().module(
        "ext",
        ModuleConfig::from_path(extism()).capabilities(caps()),
    ));
    check_host_api(&backend(&app), &app, "ext", true);
}

#[test]
fn extism_commands() {
    let app = app(Builder::new().module("ext", ModuleConfig::from_path(extism())));
    let b = backend(&app);
    let info = b.module("ext").unwrap();
    assert_eq!(info.engine, EngineKind::Extism);
    let names: Vec<_> = info.commands.iter().map(|c| c.name.as_str()).collect();
    assert!(
        names.contains(&"greet") && names.contains(&"count"),
        "{names:?}"
    );
    assert!(!names.contains(&"on_event"), "{names:?}");

    assert_eq!(
        b.invoke("ext", "greet", json!({ "name": "Extism" }))
            .unwrap(),
        json!("Hello, Extism!")
    );
    assert_eq!(b.invoke("ext", "count", Value::Null).unwrap(), json!(1));
    assert_eq!(b.invoke("ext", "count", Value::Null).unwrap(), json!(2));
    // camelCase names resolve to snake_case exports.
    assert_eq!(
        b.invoke("ext", "lastEvent", Value::Null).unwrap(),
        Value::Null
    );
    match b.invoke("ext", "fail", Value::Null) {
        Err(Error::Command(v)) => assert!(v.as_str().unwrap().contains("always fails"), "{v}"),
        other => panic!("expected command error, got {other:?}"),
    }
    assert!(matches!(
        b.invoke("ext", "nope", Value::Null),
        Err(Error::CommandNotFound { .. })
    ));
    // Traps are runtime errors, not command errors.
    assert!(matches!(
        b.invoke("ext", "crash", Value::Null),
        Err(Error::Runtime(_))
    ));
    assert_eq!(
        b.invoke("ext", "greet", json!({ "name": "again" }))
            .unwrap(),
        json!("Hello, again!")
    );

    // Event handlers aren't commands.
    assert!(matches!(
        b.invoke("ext", "on_event", Value::Null),
        Err(Error::CommandNotFound { .. })
    ));
}

#[test]
fn embedded_bytes_and_unload() {
    let bytes = std::fs::read(component()).unwrap();
    let app = app(Builder::new().module("embedded", ModuleConfig::from_bytes(bytes)));
    let b = backend(&app);
    assert_eq!(
        b.invoke("embedded", "add", json!({ "a": 1, "b": 2 }))
            .unwrap(),
        json!(3)
    );
    assert!(b.reload("embedded").is_err());
    b.unload("embedded").unwrap();
    assert!(matches!(
        b.invoke("embedded", "add", json!({ "a": 1, "b": 2 })),
        Err(Error::ModuleNotFound(_))
    ));
}

fn copy(from: &Path, to: &Path) {
    // Write to a temp file and rename, like build tools do.
    let tmp = to.with_extension("tmp");
    std::fs::copy(from, &tmp).unwrap();
    std::fs::rename(&tmp, to).unwrap();
}

#[test]
fn hot_reload() {
    let dir = temp_dir("hot-reload");
    let path = dir.join("hot.wasm");
    copy(&component(), &path);

    let app = app(Builder::new().module("hot", ModuleConfig::from_path(&path).watch(true)));
    let b = backend(&app);
    let (tx, rx) = mpsc::channel();
    app.listen_any(tauri_plugin_wasm_backend::EVENT_MODULE_RELOADED, move |e| {
        tx.send(e.payload().to_string()).unwrap();
    });
    assert_eq!(b.module("hot").unwrap().engine, EngineKind::Component);

    // Replacing the file swaps the module, even across engines.
    copy(&extism(), &path);
    let payload: Value = serde_json::from_str(&wait_for(&rx)).unwrap();
    assert_eq!(payload["generation"], json!(1));
    assert_eq!(payload["engine"], json!("extism"));
    assert_eq!(
        b.invoke("hot", "greet", json!({ "name": "reloaded" }))
            .unwrap(),
        json!("Hello, reloaded!")
    );
}

#[test]
fn modules_missing_at_startup_load_when_built() {
    let dir = temp_dir("pending");
    let path = dir.join("late.wasm");

    let app = app(Builder::new().module("late", ModuleConfig::from_path(&path).watch(true)));
    let b = backend(&app);
    let (tx, rx) = mpsc::channel();
    app.listen_any(tauri_plugin_wasm_backend::EVENT_MODULE_LOADED, move |e| {
        tx.send(e.payload().to_string()).unwrap();
    });
    match b.invoke("late", "add", Value::Null) {
        Err(Error::NotLoaded { module, message }) => {
            assert_eq!(module, "late");
            assert!(message.contains("Has it been built?"), "{message}");
        }
        other => panic!("expected `NotLoaded`, got {other:?}"),
    }

    copy(&component(), &path);
    let payload: Value = serde_json::from_str(&wait_for(&rx)).unwrap();
    assert_eq!(payload["name"], json!("late"));
    assert_eq!(
        b.invoke("late", "add", json!({ "a": 2, "b": 2 })).unwrap(),
        json!(4)
    );
}

#[test]
fn external_plugins() {
    let dir = temp_dir("external");
    copy(&extism(), &dir.join("third-party.wasm"));

    let app = app(Builder::new().hot_reload(true).external(
        ExternalConfig::new(&dir).capabilities(Capabilities::default().allow_host_command("echo")),
    ));
    let b = backend(&app);
    let info = b.module("third-party").unwrap();
    assert!(info.external);
    assert!(!info.exposed);
    assert_eq!(
        b.invoke(
            "third-party",
            "call_host",
            json!({ "command": "echo", "args": 1 })
        )
        .unwrap(),
        json!({ "module": "third-party", "args": 1 })
    );
    // The external capability set is enforced.
    let err = b
        .invoke(
            "third-party",
            "emit_event",
            json!({ "event": "test://x", "payload": 1 }),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("not allowed"), "{err}");

    // New plugins dropped into the directory are picked up, removed ones unloaded.
    let (tx, rx) = mpsc::channel();
    app.listen_any(tauri_plugin_wasm_backend::EVENT_MODULE_LOADED, move |e| {
        tx.send(e.payload().to_string()).unwrap();
    });
    copy(&component(), &dir.join("another.wasm"));
    let payload: Value = serde_json::from_str(&wait_for(&rx)).unwrap();
    assert_eq!(payload["name"], json!("another"));

    let (tx, rx) = mpsc::channel();
    app.listen_any(tauri_plugin_wasm_backend::EVENT_MODULE_UNLOADED, move |e| {
        tx.send(e.payload().to_string()).unwrap();
    });
    std::fs::remove_file(dir.join("third-party.wasm")).unwrap();
    assert_eq!(wait_for(&rx), r#""third-party""#);
    assert!(b.module("third-party").is_err());
}

#[test]
fn external_plugins_dir_created_at_startup_is_watched() {
    let dir = temp_dir("external-missing");
    std::fs::remove_dir_all(&dir).unwrap();

    let app = app(Builder::new()
        .hot_reload(true)
        .external(ExternalConfig::new(&dir)));
    assert!(dir.is_dir());
    let (tx, rx) = mpsc::channel();
    app.listen_any(tauri_plugin_wasm_backend::EVENT_MODULE_LOADED, move |e| {
        tx.send(e.payload().to_string()).unwrap();
    });
    copy(&extism(), &dir.join("late-plugin.wasm"));
    let payload: Value = serde_json::from_str(&wait_for(&rx)).unwrap();
    assert_eq!(payload["name"], json!("late-plugin"));
}

#[test]
fn typescript_out_dir() {
    let dir = temp_dir("typescript");
    let app = app(Builder::new()
        .module("fixture", ModuleConfig::from_path(component()))
        .typescript_out_dir(&dir));
    let _ = app.state::<WasmBackend<MockRuntime>>();
    let ts = std::fs::read_to_string(dir.join("fixture.ts")).unwrap();
    assert!(ts.contains("export const fixture = {"), "{ts}");
}

/// Runs the example's JavaScript component (built with componentize-qjs by
/// `pnpm wasm:build` there) when
/// `WASM_BACKEND_JS_FIXTURE` points to it.
#[test]
fn javascript_component() {
    let Ok(path) = std::env::var("WASM_BACKEND_JS_FIXTURE") else {
        eprintln!("WASM_BACKEND_JS_FIXTURE not set, skipping");
        return;
    };
    let app = app(Builder::new());
    let b = backend(&app);
    let caps = Capabilities::default()
        .allow_emit("greeter://*")
        .listen("app://ping");
    // It imports the `app_version` host command, so it needs the capability.
    let err = b
        .load(
            "greeter",
            ModuleConfig::from_path(&path).capabilities(caps.clone()),
        )
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("not allowed to invoke host command `app_version`"),
        "{err}"
    );

    let info = b
        .load(
            "greeter",
            ModuleConfig::from_path(&path).capabilities(caps.allow_host_command("app_version")),
        )
        .unwrap();
    assert!(info.warnings.is_empty(), "{:?}", info.warnings);
    let out = b
        .invoke("greeter", "greet", json!({ "name": "JS" }))
        .unwrap();
    assert!(out.as_str().unwrap().contains("JS"), "{out}");
    let out = b
        .invoke(
            "greeter",
            "describe",
            json!({ "person": { "name": "Ada", "ageYears": 36 } }),
        )
        .unwrap();
    assert_eq!(out, json!("Ada is 36 years old (app v1.0.0)"));
    match b.invoke(
        "greeter",
        "describe",
        json!({ "person": { "name": "", "ageYears": 1 } }),
    ) {
        Err(Error::Command(v)) => assert_eq!(v, json!("a person needs a name")),
        other => panic!("expected command error, got {other:?}"),
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    major: u32,
    minor: u32,
    pre_release: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddArgs {
    left_side: i32,
    right_side: i32,
}

/// Host commands backing every import of the typed fixture.
fn typed_host_commands(builder: Builder<MockRuntime>) -> Builder<MockRuntime> {
    builder
        .host_command("add_numbers", |_, args: AddArgs| {
            args.left_side
                .checked_add(args.right_side)
                .ok_or_else(|| "overflow".to_string())
        })
        .host_command("fail_hard", |_, args: Value| {
            Err::<(), _>(args["message"].as_str().unwrap_or_default().to_string())
        })
        .host_command("storage.get", |_, args: Value| {
            Ok::<_, String>((args["key"] == "known").then_some("value"))
        })
        .host_command("now_ms", |_, _: ()| Ok::<_, String>(1234u64))
}

fn typed_caps() -> Capabilities {
    Capabilities::default()
        .allow_host_command("app_version")
        .allow_host_command("add_numbers")
        .allow_host_command("fail_hard")
        .allow_host_command("storage.*")
        .allow_host_command("now_ms")
}

#[test]
fn typed_host_imports() {
    let app = tauri::test::mock_builder()
        .plugin(
            typed_host_commands(Builder::new())
                .host_command("app_version", |_, _: ()| {
                    Ok::<_, String>(Version {
                        major: 1,
                        minor: 2,
                        pre_release: Some("beta".into()),
                    })
                })
                .module(
                    "typed",
                    ModuleConfig::from_path(typed()).capabilities(typed_caps()),
                )
                .build(),
        )
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let b = backend(&app);

    // Records come back typed; no JSON strings on either side.
    assert_eq!(
        b.invoke("typed", "version", Value::Null).unwrap(),
        json!("1.2-beta")
    );
    // Arguments arrive keyed by camelCase parameter name; a host `Err`
    // becomes the `err` case of a `result` import.
    assert_eq!(
        b.invoke("typed", "add", json!({ "a": 2, "b": 40 }))
            .unwrap(),
        json!(42)
    );
    match b.invoke("typed", "add", json!({ "a": i32::MAX, "b": 1 })) {
        Err(Error::Command(v)) => assert_eq!(v, json!("overflow")),
        other => panic!("expected command error, got {other:?}"),
    }
    // `interface.function` host commands, and option results.
    assert_eq!(
        b.invoke("typed", "lookup", json!({ "key": "known" }))
            .unwrap(),
        json!("value")
    );
    assert_eq!(
        b.invoke("typed", "lookup", json!({ "key": "other" }))
            .unwrap(),
        Value::Null
    );
    // Without a `result` to put it in, a host error traps with its message.
    match b.invoke("typed", "fail-hard", json!({ "message": "boom" })) {
        Err(Error::Runtime(msg)) => {
            assert!(msg.starts_with("host command `fail_hard`"), "{msg}");
            assert!(msg.contains("failed: boom"), "{msg}");
        }
        other => panic!("expected runtime error, got {other:?}"),
    }

    // The imports are listed with their registered names and WIT types.
    let info = b.module("typed").unwrap();
    let mut imports: Vec<_> = info.imports.iter().map(|c| c.name.as_str()).collect();
    imports.sort();
    assert_eq!(
        imports,
        [
            "add_numbers",
            "app_version",
            "fail_hard",
            "now_ms",
            "storage.get"
        ],
        "{imports:?}"
    );
    let add = info
        .imports
        .iter()
        .find(|c| c.name == "add_numbers")
        .unwrap();
    assert_eq!(add.result.as_deref(), Some("result<s32, string>"));
    assert_eq!(add.params[0].name, "leftSide");
    // World-level function imports.
    assert_eq!(b.invoke("typed", "now", Value::Null).unwrap(), json!(1234));
    assert!(info.warnings.is_empty(), "{:?}", info.warnings);
}

#[test]
fn typed_host_imports_are_checked_at_load() {
    let app = tauri::test::mock_builder()
        .plugin(
            Builder::new()
                .host_command("app_version", |_, _: ()| Ok::<_, String>("not a record"))
                .host_command("add_numbers", |_, _: Value| Ok::<_, String>(0))
                // Same words as `storage.get`, but not the qualified command.
                .host_command("storage_get", |_, _: Value| Ok::<_, String>(0))
                .build(),
        )
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let b = backend(&app);

    // Missing host commands and missing capabilities are all reported at
    // once, before anything runs.
    let err = b
        .load(
            "typed",
            ModuleConfig::from_path(typed())
                .capabilities(Capabilities::default().allow_host_command("app_version")),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("failed to load"), "{err}");
    assert!(
        err.contains("`test:typed/storage#get` needs a host command named `storage.get` or `get`"),
        "{err}"
    );
    assert!(
        err.contains("registered: add_numbers, app_version, storage_get"),
        "{err}"
    );
    assert!(
        err.contains("not allowed to invoke host command `add_numbers` (add \"add_numbers\" to `capabilities.hostCommands`)"),
        "{err}"
    );
    assert!(err.contains("`test:typed/app#fail-hard`"), "{err}");
    assert!(matches!(b.module("typed"), Err(Error::NotLoaded { .. })));
}

#[test]
fn typed_host_import_type_mismatch() {
    // `app_version` returns a string where the module imports a record.
    let app = tauri::test::mock_builder()
        .plugin(
            typed_host_commands(Builder::new())
                .host_command("app_version", |_, _: ()| Ok::<_, String>("1.2"))
                .module(
                    "typed",
                    ModuleConfig::from_path(typed()).capabilities(typed_caps()),
                )
                .build(),
        )
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let b = backend(&app);
    match b.invoke("typed", "version", Value::Null) {
        Err(Error::Runtime(msg)) => {
            assert!(
                msg.contains("host command `app_version` returned a value that doesn't match its import `test:typed/app#app-version`"),
                "{msg}"
            );
            assert!(msg.contains("expected an object"), "{msg}");
        }
        other => panic!("expected runtime error, got {other:?}"),
    }
    // Arguments the host command can't deserialize fail with serde's message.
    let app = tauri::test::mock_builder()
        .plugin(
            typed_host_commands(Builder::new())
                .host_command("app_version", |_, _: ()| Ok::<_, String>("1.2"))
                .host_command("add_numbers", |_, args: AddArgs| {
                    Ok::<_, String>(args.left_side)
                })
                .build(),
        )
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let b = backend(&app);
    b.load(
        "typed",
        ModuleConfig::from_path(typed()).capabilities(typed_caps()),
    )
    .unwrap();
    assert_eq!(
        b.invoke("typed", "add", json!({ "a": 5, "b": 1 })).unwrap(),
        json!(5)
    );
}

#[test]
fn configuration_warnings() {
    let app = app(typed_host_commands(Builder::new()));
    let b = backend(&app);

    // A capability naming a host command that doesn't exist (a typo, or a
    // command renamed in Rust) is flagged when the module loads.
    let info = b
        .load(
            "fixture",
            ModuleConfig::from_path(component()).capabilities(
                Capabilities::default()
                    .allow_host_command("echo")
                    .allow_host_command("app_verison")
                    .allow_state("*")
                    .listen("app://ping"),
            ),
        )
        .unwrap();
    assert_eq!(info.warnings.len(), 1, "{:?}", info.warnings);
    assert!(
        info.warnings[0].contains("entry `app_verison` matches no registered host command (registered: `add_numbers`, `app_version`"),
        "{:?}",
        info.warnings
    );

    // So are subscriptions to events the module can't receive.
    let info = b
        .load(
            "typed",
            ModuleConfig::from_path(typed()).capabilities(typed_caps().listen("app://ping")),
        )
        .unwrap();
    assert_eq!(info.warnings.len(), 1, "{:?}", info.warnings);
    assert!(
        info.warnings[0].contains("subscribes to `app://ping` but the module has no event handler"),
        "{:?}",
        info.warnings
    );
    // Extism modules with an `on_event` export are fine.
    let info = b
        .load(
            "ext",
            ModuleConfig::from_path(extism()).capabilities(caps()),
        )
        .unwrap();
    assert!(info.warnings.is_empty(), "{:?}", info.warnings);
}

#[test]
fn load_gate_and_restart_limit() {
    let dir = temp_dir("gated");
    copy(&extism(), &dir.join("approved.wasm"));
    copy(&component(), &dir.join("unknown.wasm"));

    let (tx, rx) = mpsc::channel();
    let app = app(Builder::new()
        .hot_reload(false)
        .external(ExternalConfig::new(&dir).capabilities(Capabilities::default().max_restarts(0)))
        .load_gate(move |app, request| {
            // The gate runs with the app, before the module is compiled.
            assert_eq!(request.sha256.len(), 64);
            assert!(request.external);
            let _ = app.package_info();
            tx.send(request.name.to_string()).unwrap();
            if request.name == "approved" {
                Ok(())
            } else {
                Err("this plugin has not been approved".to_string())
            }
        }));
    let b = backend(&app);
    let mut asked = [wait_for(&rx), wait_for(&rx)];
    asked.sort();
    assert_eq!(asked, ["approved", "unknown"]);
    assert!(matches!(b.module("unknown"), Err(Error::NotLoaded { .. })));
    // What the gate refused is listed with everything a user would be asked.
    let inactive = b.inactive();
    assert_eq!(inactive.len(), 1);
    assert_eq!(inactive[0].name, "unknown");
    assert_eq!(inactive[0].reason, InactiveReason::Denied);
    assert!(inactive[0].message.contains("has not been approved"));
    assert_eq!(inactive[0].sha256.as_deref().map(str::len), Some(64));
    assert!(inactive[0].external);

    let info = b.module("approved").unwrap();
    assert_eq!((info.traps, info.stopped), (0, false));
    assert_eq!(info.sha256.len(), 64);

    // With no restarts left, the first trap stops the plugin.
    let (tx, rx) = mpsc::channel();
    app.listen_any(tauri_plugin_wasm_backend::EVENT_MODULE_TRAPPED, move |e| {
        tx.send(e.payload().to_string()).unwrap();
    });
    assert!(matches!(
        b.invoke("approved", "crash", Value::Null),
        Err(Error::Runtime(_))
    ));
    let trap: Value = serde_json::from_str(&wait_for(&rx)).unwrap();
    assert_eq!(trap["module"], json!("approved"));
    assert_eq!(
        (&trap["traps"], &trap["stopped"]),
        (&json!(1), &json!(true))
    );
    let err = b
        .invoke("approved", "greet", json!({ "name": "x" }))
        .unwrap_err();
    assert!(matches!(err, Error::Stopped { traps: 1, .. }), "{err:?}");
    assert!(b.module("approved").unwrap().stopped);

    // A reload starts it again.
    b.reload("approved").unwrap();
    assert_eq!(
        b.invoke("approved", "greet", json!({ "name": "again" }))
            .unwrap(),
        json!("Hello, again!")
    );
}

#[test]
fn module_state_survives_reloads_traps_and_restarts() {
    let dir = temp_dir("state");
    let start = || {
        app(Builder::new()
            .state_dir(dir.join("store"))
            .module(
                "fixture",
                ModuleConfig::from_path(component())
                    .capabilities(Capabilities::default().allow_state("*")),
            )
            .module(
                "ext",
                ModuleConfig::from_path(extism())
                    .capabilities(Capabilities::default().allow_state("notes/*")),
            ))
    };

    let first = start();
    let b = backend(&first);
    let visits = |b: &WasmBackend<MockRuntime>| b.invoke("fixture", "visits", Value::Null).unwrap();
    assert_eq!(visits(&b), json!(1));
    assert_eq!(visits(&b), json!(2));

    // A trap drops what the call wrote and keeps the rest; so does a reload.
    assert!(matches!(
        b.invoke(
            "fixture",
            "remember-then-crash",
            json!({ "key": "visits", "value": "99" })
        ),
        Err(Error::Runtime(_))
    ));
    assert_eq!(visits(&b), json!(3));
    b.reload("fixture").unwrap();
    assert_eq!(visits(&b), json!(4));

    // Extism modules use the same store, within their own keys.
    b.invoke(
        "ext",
        "remember",
        json!({ "key": "notes/a", "value": "hi" }),
    )
    .unwrap();
    let err = b
        .invoke("ext", "remember", json!({ "key": "other", "value": "x" }))
        .unwrap_err()
        .to_string();
    assert!(err.contains("not allowed to use state key"), "{err}");
    assert_eq!(b.state("ext").unwrap()["notes/a"], "hi");
    assert!(dir.join("store/fixture.json").is_file());
    drop(b);
    drop(first);

    // A new app, as after a restart, finds the state where it was left.
    let second = start();
    let b = backend(&second);
    assert_eq!(visits(&b), json!(5));
    assert_eq!(
        b.invoke("ext", "recall", json!({ "key": "notes/a" }))
            .unwrap(),
        json!("hi")
    );
    b.clear_state("fixture").unwrap();
    assert_eq!(visits(&b), json!(1));
}

#[test]
fn choosing_what_runs() {
    let dir = temp_dir("chosen");
    for name in ["notes", "weather", "legacy-sync"] {
        copy(&extism(), &dir.join(format!("{name}.wasm")));
    }
    let app = app(Builder::new()
        .hot_reload(false)
        // Limits every module gets, wherever it comes from.
        .limits(Limits::default().timeout_ms(60_000).max_restarts(3))
        .module(
            "greeter",
            ModuleConfig::from_path(extism()).capabilities(
                // Everything `echo`-like but one command, every event but one family.
                caps()
                    .allow_host_command("*")
                    .deny_host_command("secret")
                    .deny_emit("test://private/*"),
            ),
        )
        .module("later", ModuleConfig::from_path(extism()).enabled(false))
        .external(
            ExternalConfig::new(&dir)
                .capabilities(Capabilities::default().allow_emit("plugin://*"))
                .deny("legacy-*")
                .plugin(
                    "weather",
                    ExternalPluginConfig::default()
                        .capabilities(Capabilities::default().allow_host_command("echo")),
                ),
        ));
    let b = backend(&app);
    let names = |b: &WasmBackend<MockRuntime>| -> Vec<String> {
        b.modules().into_iter().map(|m| m.name).collect()
    };
    assert_eq!(names(&b), ["greeter", "notes", "weather"]);

    // Deny entries take back what the wildcards grant.
    let call = |command: &str| {
        b.invoke(
            "greeter",
            "call_host",
            json!({ "command": command, "args": null }),
        )
    };
    assert_eq!(call("app_version").unwrap(), json!("1.0.0"));
    assert!(
        call("secret")
            .unwrap_err()
            .to_string()
            .contains("not allowed")
    );
    let emit = |event: &str| {
        b.invoke(
            "greeter",
            "emit_event",
            json!({ "event": event, "payload": 1 }),
        )
    };
    assert!(emit("test://public").is_ok());
    assert!(emit("test://private/key").is_err());

    // The shared limits reach every module without its own.
    for info in b.modules() {
        assert_eq!(info.capabilities.timeout_ms, Some(60_000), "{}", info.name);
        assert_eq!(info.capabilities.max_restarts, Some(3), "{}", info.name);
    }
    // One plugin's capabilities replace the shared ones.
    let weather = b.module("weather").unwrap();
    assert_eq!(weather.capabilities.host_commands, ["echo"]);
    assert!(weather.capabilities.events.emit.is_empty());
    assert_eq!(
        b.module("notes").unwrap().capabilities.events.emit,
        ["plugin://*"]
    );

    // Everything that isn't running, and why.
    let inactive = b.inactive();
    let listed: Vec<_> = inactive
        .iter()
        .map(|m| (m.name.as_str(), m.reason))
        .collect();
    assert_eq!(
        listed,
        [
            ("later", InactiveReason::Disabled),
            ("legacy-sync", InactiveReason::Denied)
        ]
    );
    assert!(matches!(
        b.invoke("later", "count", Value::Null),
        Err(Error::Disabled(_))
    ));

    // Switching modules on and off at runtime, external plugins included.
    assert_eq!(b.enable("later").unwrap().name, "later");
    let (tx, rx) = mpsc::channel();
    app.listen_any(tauri_plugin_wasm_backend::EVENT_MODULE_UNLOADED, move |e| {
        tx.send(e.payload().to_string()).unwrap();
    });
    b.disable("notes").unwrap();
    assert_eq!(wait_for(&rx), r#""notes""#);
    b.sync_external();
    assert_eq!(names(&b), ["greeter", "later", "weather"]);
    // The lists are the app's decision: `enable` doesn't get around them.
    assert!(matches!(b.enable("legacy-sync"), Err(Error::NotAllowed(_))));
    assert!(b.enable("notes").is_ok());
    assert_eq!(b.inactive().len(), 1);
}

#[test]
fn disabled_modules_are_remembered_when_asked_to() {
    let dir = temp_dir("remembered");
    let plugins = dir.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    copy(&extism(), &plugins.join("notes.wasm"));
    let start = |remember: bool| {
        let builder = Builder::new()
            .hot_reload(false)
            .module("greeter", ModuleConfig::from_path(extism()))
            .module("stats", ModuleConfig::from_path(extism()))
            .external(ExternalConfig::new(&plugins));
        app(if remember {
            builder
                .remember_disabled(true)
                .disabled_file(dir.join("disabled.json"))
        } else {
            builder
        })
    };
    let running = |b: &WasmBackend<MockRuntime>| -> Vec<String> {
        b.modules().into_iter().map(|m| m.name).collect()
    };
    let off = |b: &WasmBackend<MockRuntime>| -> Vec<String> {
        b.inactive().into_iter().map(|m| m.name).collect()
    };

    // By default nothing is kept: a new run starts from the configuration.
    let first = start(false);
    let b = backend(&first);
    b.disable("greeter").unwrap();
    assert_eq!(running(&b), ["notes", "stats"]);
    assert!(!dir.join("disabled.json").exists());
    drop((b, first));
    let second = start(false);
    assert_eq!(running(&backend(&second)), ["greeter", "notes", "stats"]);
    drop(second);

    // Opted in: an app module and an external plugin stay off.
    let third = start(true);
    let b = backend(&third);
    b.disable("greeter").unwrap();
    b.disable("notes").unwrap();
    assert!(matches!(b.disable("nope"), Err(Error::ModuleNotFound(_))));
    drop((b, third));
    let fourth = start(true);
    let b = backend(&fourth);
    assert_eq!(running(&b), ["stats"]);
    assert_eq!(off(&b), ["greeter", "notes"]);
    assert!(
        b.inactive()
            .iter()
            .all(|m| m.reason == InactiveReason::Disabled)
    );
    // Scanning the plugins directory doesn't bring the plugin back.
    b.sync_external();
    assert_eq!(running(&b), ["stats"]);

    // Enabling is remembered the same way.
    b.enable("notes").unwrap();
    assert!(matches!(b.enable("nope"), Err(Error::ModuleNotFound(_))));
    drop((b, fourth));
    let fifth = start(true);
    let b = backend(&fifth);
    assert_eq!(running(&b), ["notes", "stats"]);
    assert_eq!(off(&b), ["greeter"]);
}
