# Reference

For a start, see the [README](../README.md).

- [Where modules come from](#where-modules-come-from)
- [Commands, arguments and results](#commands-arguments-and-results)
- [Host API](#host-api)
- [What catches a change](#what-catches-a-change)
- [Capabilities](#capabilities)
- [Deciding what runs](#deciding-what-runs)
- [TypeScript types](#typescript-types)
- [Extism modules](#extism-modules)
- [Command line](#command-line)
- [Cargo features](#cargo-features)

## Where modules come from

A module is configured under its name, in `tauri.conf.json` or with
`Builder::module`. Everything about it is optional:

```jsonc
"modules": {
  // wasm/greeter, built by `wasm-backend`: it may do nothing but compute and log.
  "greeter": {},
  // Built by something else.
  "legacy": {
    "path": "modules/legacy.wasm",            // release: in the bundled resources
    "devPath": "../legacy/out/legacy.wasm"    // debug: seen from src-tauri
  }
}
```

Without a `path`, that is `wasm/<name>.wasm` in the resources, and
`../wasm/dist/<name>.wasm` in debug builds. Paths may start with `$APPDATA`,
`$APPLOCALDATA`, `$APPCACHE`, `$APPCONFIG`, `$RESOURCE` or `$TEMP`.

Modules can also be embedded in the binary
(`ModuleConfig::from_bytes(include_bytes!(…))`), loaded at runtime
(`app.wasm_backend().load(name, config)`), or found in a directory
([third-party plugins](third-party-plugins.md)).

Hot reload watches the files in debug builds; `Builder::hot_reload(true)`
does it in release builds too. A new version is compiled while the old one
keeps answering, then swapped in. A call that still runs 2 seconds later (an
endless loop, say) is interrupted.

## Commands, arguments and results

| Tauri (Rust command)                     | WIT module                                         |
|------------------------------------------|----------------------------------------------------|
| `#[tauri::command] fn get_user(user_id)` | `export get-user: func(user-id: u32) -> …`         |
| `invoke('get_user', { userId })`         | `invokeModule('m', 'get_user', { userId })`        |
| `Result<T, E>` → resolve / reject        | `result<T, E>` → resolve / reject                  |

- Command names match across `kebab-case`, `snake_case` and `camelCase`.
  Functions in an exported interface are invoked as `interface.function`.
- Arguments are an object keyed by parameter name (any casing).
- Values follow [jco](https://github.com/bytecodealliance/jco)'s JS
  conventions: records are objects with camelCase keys, `option<T>` is
  `T | null`, enums are strings, variants are `{ tag, val }`, flags are arrays
  of names, `list<u8>` is an array of numbers.

### Errors

There are two kinds, and the frontend can tell them apart:

| What happened                               | The promise rejects with                         | The module's memory |
|---------------------------------------------|--------------------------------------------------|---------------------|
| The command returned an `err`: a Rust `Err`, or a JS `throw` in a function declared `-> result<T, E>` | that value, unchanged | kept |
| The module crashed: a panic, a timeout, out of memory, or a JS `throw` in a function without a `result` | `WasmBackendError` of kind `runtime`, with the module's own message | reset |
| The call never reached the module: no such module or command, wrong arguments, not allowed, … | `WasmBackendError` of another kind | kept |

So declare commands that can fail as `-> result<T, E>`. And:

```ts
import { isWasmBackendError } from 'tauri-plugin-wasm-backend-api'

try {
  await greeter.divide(1, 0)
} catch (e) {
  if (isWasmBackendError(e, 'runtime')) console.error('crashed:', e.message)
  else if (isWasmBackendError(e)) console.error(e.kind, e.message)
  else alert(e) // what the module threw: 'division by zero'
}
```

The kinds are `module-not-found`, `not-loaded` (its load failed; the message
says why), `disabled`, `command-not-found`, `invalid-args`, `not-allowed`,
`runtime`, `stopped`, `reentrant`, `load`, `state`, `engine-disabled`, `io`
and `tauri`. In Rust, `Error` has a variant for each, and `Error::Command`
for the module's own.

After a crash the module is started afresh for the next call, and
`wasm-backend://module-trapped` is emitted (`onModuleTrapped`). With the
`maxRestarts` capability, a module that keeps crashing is stopped until it is
reloaded.

A module that fails to *build* never reaches the app: the build reports it,
and the previous version keeps running.

## Host API

Modules call into the app through the `tauri:backend/host` interface
([`wit/backend.wit`](../wit/backend.wit)). Payloads are JSON strings:

| function                       | capability needed                 |
|--------------------------------|-----------------------------------|
| `log(level, message)`          | none                              |
| `emit(event, payload)`         | `events.emit` matches the event   |
| `invoke(command, args)`        | `hostCommands` matches the command|

What modules log, and what they print (`console.log`, `println!`), goes to
the app's log: the `log` crate, target `wasm_backend`. In debug builds of an
app without a logger it goes to the terminal instead.

A module's memory is reset whenever it is reloaded (every hot reload) or
traps. For what should outlive that, import the `tauri:backend/state`
interface next to the base world: a key-value store of the module's own,
kept by the app.

```wit
world counter {
  include tauri:backend/module@0.1.0;
  import tauri:backend/state@0.1.0;
  export next: func() -> u32;
}
```

| function             | capability needed          |
|----------------------|----------------------------|
| `get(key)`           | `state` matches the key    |
| `set(key, value)`    | `state` matches the key    |
| `remove(key)`        | `state` matches the key    |
| `keys()`             | lists the keys `state` matches |

Values are strings (at most 64 KiB; keys at most 256 bytes). Writes made
during a call are kept when it returns and dropped if it traps, so a crash
never leaves half an update behind. State is stored in
`$APPDATA/wasm-backend/state`, one JSON file per module, so it survives
restarting the app; change the directory with `"stateDir"` (or
`Builder::state_dir`), or keep it elsewhere with `Builder::state_store`.
From Rust, `app.wasm_backend().state(module)` reads a module's store and
`clear_state(module)` wipes it (unloading a module keeps its state).

Events named in `events.listen` (e.g. emitted by the frontend with
`emit('app://ping', …)`) are delivered to the module's `on-event` export.

Host commands are registered with `Builder::host_command`. They take one
`Deserialize` value, by convention a struct with the named arguments, and return `Result<impl Serialize, impl Display>`, and
receive a `HostCallContext` with the `AppHandle` and the calling module's name.
Like module commands, their names match across `snake_case`, `kebab-case` and
`camelCase`, and "no arguments" may be sent as `null` or `{}`.

### Typed host commands

Instead of passing JSON strings to `invoke`, a WIT module can import host
commands as ordinary typed functions. Every function imported from an
interface outside `wasi:*` and `tauri:backend/*` is backed by the host command
with the same name (`interface.function` is tried first, then `function`):

```wit
interface app {
  record version { major: u32, minor: u32 }
  app-version: func() -> version;                                 // host command `app_version`
  add-numbers: func(left-side: s32, right-side: s32) -> result<s32, string>;
}

world greeter {
  include tauri:backend/module@0.1.0;
  import app;
}
```

```js
import { appVersion, addNumbers } from 'example:greeter/app'
const { major } = appVersion()
```

```rust
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddArgs { left_side: i32, right_side: i32 }

Builder::new().host_command("add_numbers", |_ctx, a: AddArgs| {
    a.left_side.checked_add(a.right_side).ok_or("overflow")
})
```

- Arguments reach the host command as an object keyed by camelCase
  parameter name, the way `invoke` arguments reach a Tauri command, and its
  JSON result is converted to the declared WIT type.
- A host `Err` becomes the `err` case of a `result` return type. Without one
  it traps the module, like a `throw` in an export without a `result`.
- Imports are checked **when the module loads**: each one needs a registered
  host command that `capabilities.hostCommands` allows. A missing, renamed or
  disallowed command fails the load with every problem listed (a hot reload
  keeps the previous version running), instead of failing at the first call.
  `ModuleInfo::imports` lists them, e.g. to show what a plugin will use.

Publishing the interface as a `.wit` file gives plugin authors the app's
contract to build against; wit-bindgen turns it into typed Rust functions,
so a change there breaks their build instead of their plugin.

## What catches a change

Each boundary of a module is checked as early as the information exists:

| You change…                                  | Caught by                                                                                         | When            |
|----------------------------------------------|---------------------------------------------------------------------------------------------------|-----------------|
| A WIT export (name, parameters, types)       | The regenerated [TypeScript bindings](#typescript-types): type errors at frontend call sites      | on reload       |
| …called through untyped `invokeModule`       | `invalid arguments for …: missing required key …` / `expected …, got …`                           | on call         |
| A host command's name                        | Modules importing it fail to load; stale `hostCommands` entries become `ModuleInfo::warnings`     | on load         |
| A host command's result type                 | Typed imports: `host command … returned a value that doesn't match its import …: .field: …`      | on call         |
| A host command's argument type               | `invalid arguments for host command …` (serde's message)                                          | on call         |
| A module's imports or capabilities           | Load error listing every import that is unregistered or not allowed                              | on load         |
| `events.listen` for a module without handler | `ModuleInfo::warnings`                                                                            | on load         |
| Module calls through string `invoke`         | Only the call itself: arguments and result are untyped JSON                                       | on call         |
| An argument the command doesn't have         | A warning in the log                                                                              | on call         |
| Event payloads, Extism exports               | Not checked (untyped, like Tauri events); bindings use `unknown`                                  | -               |

Warnings are logged (`log` crate, target `wasm_backend`) and included in the
`ModuleInfo` sent with `wasm-backend://module-loaded`/`-reloaded`, so a dev UI
can show them. Frontend type errors only appear if something type-checks the
frontend: the example runs `svelte-check --watch` next to its dev server, so a
changed WIT signature shows up in the `tauri dev` terminal.

## Capabilities

Modules are deny-by-default: one without capabilities can compute and log,
and nothing else.

```jsonc
"capabilities": {
  "hostCommands": ["app_version", "db_*", "!db_drop"],  // `*` wildcards, `!` denies
  "state": ["*"],                           // keys of its state store
  "events": {
    "emit": ["greeter://*"],
    "listen": ["app://ping"]                // exact names, no wildcards
  },
  "wasi": {
    "stdio": true,                          // print to the app's stdout/stderr, not its log
    "env": { "MODE": "dev" },               // Extism: exposed as config values
    "preopens": [{ "host": "$APPDATA/greeter", "guest": "/data", "readOnly": false }],
    "network": false                        // WIT only: TCP/UDP/DNS
  },
  "allowedHosts": ["api.example.com"],      // Extism HTTP only
  "memoryLimitMb": 64,
  "timeoutMs": 1000,
  "maxRestarts": 3                          // stop after the 4th trap, until reloaded
}
```

Grant broadly or precisely, as the module calls for:

- **`*` matches anything**, so `"hostCommands": ["*"]` is every host command
  and `"db_*"` a family of them.
- **An entry starting with `!` denies**, and always wins: `["db_*",
  "!db_drop"]` is every `db_` command but one, however the module spells it
  (`dbDrop`, `db-drop`). This works in `hostCommands`, `events.emit` and
  `state`.
- **`$MODULE` is the module's name**, in `events` and preopens. Use it where
  several modules share capabilities: `"plugin://$MODULE/*"`.
- **Two families of events are reserved**: nothing lets a module emit
  `tauri://*` or `wasm-backend://*`, which listeners trust to come from the
  app itself.
- **Limits can be set once for all modules.** `timeoutMs`, `memoryLimitMb`
  and `maxRestarts` under `limits` apply to every module that doesn't set
  its own, external plugins and modules loaded at runtime included. What
  nobody sets is unlimited for your own modules; external plugins get 30
  seconds a call and 256 MiB.


  ```jsonc
  "plugins": { "wasm-backend": {
    "limits": { "timeoutMs": 5000, "memoryLimitMb": 128, "maxRestarts": 3 },
    "modules": { … }
  } }
  ```
- **Mistakes are reported when the module loads**, in the log and in
  `ModuleInfo::warnings`: entries that match nothing, or that the module's
  engine ignores.

In Rust, the same with builders:

```rust
use tauri_plugin_wasm_backend::{Builder, Capabilities, Limits, ModuleConfig, Preopen};

Builder::new()
    .limits(Limits::default().timeout_ms(5000).max_restarts(3))
    .module(
        "notes",
        ModuleConfig::default().capabilities(
            Capabilities::default()
                .allow_host_command("db_*")
                .deny_host_command("db_drop")
                .allow_emit("notes://*")
                .allow_state("*")
                .preopen(Preopen::new("$APPDATA/notes", "/data").read_only(true)),
        ),
    )
```

`listModules()` shows what each module holds and uses: its `capabilities`
(limits filled in), the interfaces it imports (`requires`, WIT modules
only), the SHA-256 of its bytes, how often it trapped (`traps`) and whether
it was `stopped`.

A WIT module doesn't need WASI. A Rust crate using `wit-bindgen` built with
`cargo build --target wasm32-unknown-unknown` is loaded as a component too,
and imports no `wasi:*` interface at all: the host API and the host commands
it imports are everything it can reach.

### Frontend access

The plugin's commands are regular Tauri commands, controlled by
[permissions](../permissions/autogenerated/reference.md):

- `wasm-backend:default`: `allow-invoke` and `allow-list-modules`.
- `wasm-backend:manage-modules`: for a plugin manager or a dev panel. Adds
  `allow-list-inactive-modules`, `allow-enable-module`,
  `allow-disable-module` and `allow-reload-module`.
- `allow-typescript`: a development helper.

`invoke` can call every module that is *exposed* (app modules unless
`"expose": false`; external plugins never), plus whatever `allow` scope entries
match. Like Tauri capabilities, allow entries only add access; use `deny`
entries or `"expose": false` to restrict it:

```json
{
  "identifier": "wasm-backend:allow-invoke",
  "allow": [{ "module": "greeter" }, { "module": "stats", "command": "summarize" }],
  "deny": [{ "module": "*", "command": "admin*" }]
}
```

The commands that manage modules (`reload-module`, `enable-module`,
`disable-module`) are off until a capability allows them, and then work on
every module. A scope narrows that down:

```json
{
  "identifier": "wasm-backend:allow-disable-module",
  "allow": [{ "module": "plugin-*" }],
  "deny": [{ "module": "plugin-core" }]
}
```

## Deciding what runs

A module's configuration can switch it off, and pin it to exact bytes:

```jsonc
"modules": {
  "experiments": { "enabled": false },
  "billing": { "sha256": "9f86d081…" }  // any other file is refused
}
```

At runtime, `disable` unloads a module and keeps it off (its state store is
kept), and `enable` loads it again:

```rust
app.wasm_backend().disable("experiments")?;
app.wasm_backend().enable("experiments")?;
```

```ts
import { disableModule, enableModule, listInactiveModules } from 'tauri-plugin-wasm-backend-api'
```

`listModules()` lists what runs; `listInactiveModules()`
(`wasm_backend().inactive()`) lists everything else the app knows of:

```ts
[{ name: 'experiments', reason: 'disabled', message: '`enabled` is `false`', … },
 { name: 'sketchy', reason: 'denied', message: '… this plugin has not been approved',
   sha256: '2c26b46b…', external: true, capabilities: { … } },
 { name: 'notes', reason: 'failed', message: "… can't read wasm/notes.wasm: …", … }]
```

`reason` is `disabled` (switched off), `denied` (refused by the load gate,
the external plugins' `allow`/`deny` lists or a `sha256`) or `failed` (it
could not be loaded; it is tried again when its file changes). Each entry
carries the hash and the capabilities the module would get, which is what a
plugin manager shows before asking the user.

By default the plugin keeps nothing between runs: `disable` lasts until the
app exits, and the app decides what the next run starts with. To keep a
module off, either store the user's choice with your own settings and call
`disable` at startup (or answer for it in the load gate), or let the plugin
remember it:

```rust
tauri_plugin_wasm_backend::Builder::new().remember_disabled(true)
```

With that, a module switched off with `disable` (`disableModule`) is still
off the next time the app starts, external plugins included, until `enable`
switches it on again. The names are kept in
`$APPDATA/wasm-backend/disabled.json` (change it with
`Builder::disabled_file`), and a name in that file wins over `"enabled":
true` in the configuration.

## TypeScript types

For WIT modules the plugin generates a typed client from the component's
actual exports:

```ts
// src/lib/wasm/greeter.ts (generated)
export const greeter = {
  greet: (name: string): Promise<string> => invokeModule<string>("greeter", "greet", { name }),
  describe: (person: { name: string; ageYears: number }): Promise<string> => …,
}
```

Set `typescriptOutDir` (or `Builder::typescript_out_dir`) to write these on
every load/reload in debug builds, or fetch them with `moduleTypescript(name)`.
Record and variant types are inlined, as components don't keep the names of
world-level types; name one with
`type Person = Parameters<typeof greeter.describe>[0]` instead of copying it,
so it follows the module.
With the `specta` feature, the plugin's own models (`ModuleInfo`,
`Capabilities`, …) implement `specta::Type` for use with tauri-specta.

## Extism modules

Core WASM modules use the Extism engine (or set `"engine": "extism"`). Each
exported function is a command: it receives the invoke `args` as JSON input,
and its output is parsed as JSON (or returned as a string). Errors reject the
call. Host functions take and return JSON strings:

| function       | input                    | output                                    |
|----------------|--------------------------|-------------------------------------------|
| `tauri_log`    | `{ level, message }`     | -                                         |
| `tauri_emit`   | `{ event, payload }`     | `{ "ok": null }` or `{ "err": "…" }`      |
| `tauri_invoke` | `{ command, args }`      | `{ "ok": result }` or `{ "err": "…" }`    |
| `tauri_state_get`    | `{ key }`          | `{ "ok": value or null }` or `{ "err": "…" }` |
| `tauri_state_set`    | `{ key, value }`   | `{ "ok": null }` or `{ "err": "…" }`      |
| `tauri_state_remove` | `{ key }`          | `{ "ok": null }` or `{ "err": "…" }`      |
| `tauri_state_keys`   | `{}`               | `{ "ok": [key, …] }` or `{ "err": "…" }`  |

An exported `on_event` (or `onEvent`) receives `{ event, payload }`.

In Rust ([`extism-pdk`](https://github.com/extism/rust-pdk)), see
[`examples/tauri-app/wasm/stats`](../examples/tauri-app/wasm/stats). With the
[JS PDK](https://github.com/extism/js-pdk) (`extism-js`), declare the host
functions in your `.d.ts` and call them through `Host.getFunctions()`:

```ts
declare module 'main' {
  export function greet(): I32
}
declare module 'extism:host' {
  interface user {
    tauri_emit(ptr: I64): I64
  }
}
```

```js
const { tauri_emit } = Host.getFunctions()
export function greet() {
  const { name } = JSON.parse(Host.inputString())
  const reply = tauri_emit(Memory.fromString(JSON.stringify({ event: 'greeter://greeted', payload: { name } })).offset)
  Host.outputString(`Hello, ${name}!`)
}
```

## Command line

`wasm-backend` comes with the npm package.

| Command                      | What it does                                                                                     |
|------------------------------|--------------------------------------------------------------------------------------------------|
| `new <name> [--rust]`        | Creates `wasm/<name>` and wires it into the app: configuration, permission, bundling, scripts     |
| `dev ["command" …]`          | Builds the modules, rebuilds them on change, and runs the commands next to it (first: dev server) |
| `build [name …]`             | Builds modules into `wasm/dist`                                                                  |
| `check [--fix]`              | Lists what the app lacks for its modules to work, and how to add it                              |

It edits JSON files only (not `tauri.conf.json` with comments), and tells you
the rest. `dev` rebuilds a module when something in its own directory changes.

- **JavaScript** (`wasm/<name>/index.js`): compiled by
  [componentize-qjs](https://github.com/andreiltd/componentize-qjs) (the
  QuickJS engine). Modules can import other files and npm packages that need
  neither Node nor browser APIs.
- **Rust** (`wasm/<name>/Cargo.toml`): built for `wasm32-unknown-unknown`,
  where a module can reach the app and nothing else. For WASI, set the target:

  ```toml
  [package.metadata.wasm-backend]
  target = "wasm32-wasip2"
  ```
- **Any other language**: have its toolchain write `wasm/dist/<name>.wasm`
  (to a temporary name, then rename it), or point `path` and `devPath` to
  where it does. The WIT package to build against is in
  [`wit/backend.wit`](../wit/backend.wit), or
  `tauri-plugin-wasm-backend-api/wit/backend.wit` in the npm package.

## Cargo features

All but `specta` are on by default: `component` (WIT engine), `extism` (Extism
engine), `hot-reload` (file watching), `specta` (derive `specta::Type` on the
public models for [tauri-specta](https://github.com/specta-rs/tauri-specta)).
