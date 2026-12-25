# tauri-plugin-wasm-backend, for AI agents

You are working in a Tauri 2 app that runs parts of its backend as
WebAssembly modules, or on the plugin itself
([last section](#working-on-this-repository)). This file has what you need to
do that without guessing. Details: `docs/reference.md`.

## Model

- A **module** is a directory `wasm/<name>/`, built to `wasm/dist/<name>.wasm`,
  configured under `plugins.wasm-backend.modules.<name>` in
  `src-tauri/tauri.conf.json`.
- Functions its `wit/world.wit` exports are **commands**. The frontend calls
  them: `await module('name').doIt({ param })`.
- **Host commands** are Rust functions the app registers with
  `Builder::host_command`; modules call those.
- **Capabilities** (per module, in the same configuration) say what a module
  may do. The default is nothing but computing and logging.
- **Permissions** (`src-tauri/capabilities/*.json`) say what the frontend may
  call.

## Commands

```sh
npx wasm-backend check             # what is missing in the setup; run it first, exits 1 if anything is
npx wasm-backend check --fix       # adds what can be added to JSON files
npx wasm-backend new <name>        # new JavaScript module, wired in; add --rust for Rust
npx wasm-backend build [name]      # compile; exits 1 and prints the error if it fails
npm run tauri dev                  # run the app; module changes are hot reloaded
```

To check a module without the app, build it and call it with the runtime's
example program, from a clone of
<https://github.com/AJayClauGermany/rust-wasm-core-interchange>:

```sh
cargo run --example run -- path/to/wasm/dist/<name>.wasm                      # lists its commands
cargo run --example run -- path/to/wasm/dist/<name>.wasm greet '{"name":"Ada"}'
```

## Recipes

**Add a command to a module.** Declare it in `wasm/<name>/wit/world.wit`,
then implement it: `export function` in `index.js` (camelCase), or a method of
`impl Guest` in `src/lib.rs` (snake_case). Both files change together: a
declared function without an implementation fails.

```wit
export word-count: func(text: string) -> u32;
export parse: func(text: string) -> result<list<string>, string>;   // may fail
```

**Give a module access to something.** Don't look for a way to do it inside
the module (it has no `fetch`, no file system, no timers, no environment).
Write a host command, allow it, call it:

```rust
// src-tauri/src/lib.rs; replaces `tauri_plugin_wasm_backend::init()`
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetNote { id: u32 }

tauri_plugin_wasm_backend::Builder::new()
    .host_command("get_note", |ctx, args: GetNote| {
        ctx.app.state::<Notes>().get(args.id).ok_or("no such note")
    })
    .build()
```

```json
"greeter": { "capabilities": { "hostCommands": ["get_note"] } }
```

```js
import { invoke } from 'tauri:backend/host@0.1.0'
const note = JSON.parse(invoke('get_note', JSON.stringify({ id: 7 })))   // throws if it returned Err
```

**Emit and receive events.** Allow `"events": { "emit": ["greeter://*"] }`,
then `emit('greeter://done', JSON.stringify(data))`. To receive, list exact
names in `"listen"`, include `tauri:backend/module-with-events@0.1.0` in the
world, and export `events` with `onEvent(event, payload)`; `payload` is JSON.

**Keep data.** Module variables are reset by every reload and crash. Add
`import tauri:backend/state@0.1.0;` to the world, allow `"state": ["*"]`, and
use `get`, `set`, `remove`, `keys` from `tauri:backend/state@0.1.0`. Values
are strings.

**Run plugins from users.** Follow `docs/third-party-plugins.md`.

## Rules

- Payloads and arguments of `emit` and `invoke` are JSON *strings*:
  `JSON.stringify` and `JSON.parse` them. (Typed host commands don't need it.)
- Declare what can fail as `-> result<T, string>`. A `throw` or panic
  anywhere else is a crash: the caller gets a `WasmBackendError` of kind
  `runtime`, and the module loses its memory.
- Host commands take one object with named arguments (a struct in Rust), also
  for a single one.
- Grant the narrowest capability that works. Not `"*"` to get rid of an error.
- Host commands run with the app's rights: validate their arguments.
- Don't edit `wasm/dist/`, `wasm/*/wit/deps/tauri-backend/` or the files in
  `typescriptOutDir`: they are generated.
- Names: `kebab-case` in WIT, `camelCase` in JavaScript, `snake_case` in Rust;
  all are accepted when calling. Records have camelCase keys, `option` is
  `null`, enums are strings, variants are `{ tag, val }`.
- A module runs one call at a time, and can't be called again by a host
  command it is waiting for.
- JavaScript modules run in QuickJS: standard ECMAScript and `console`, no Node
  or browser APIs. TypeScript has to be compiled to `index.js` first.

## Verify

1. `npx wasm-backend check` exits 0.
2. `npx wasm-backend build` exits 0.
3. While the app runs, its terminal has `loaded WASM module` or `reloaded` for
   the module, and no `[wasm_backend] WARN` for it. A warning names a likely
   mistake; read it before changing anything else.
4. If a call fails, look at `error.kind` and `error.message`, not only at the
   text on screen; `listInactiveModules()` says why a module isn't running.

## Working on this repository

- `src/`: the Tauri side (builder, IPC commands, permissions). The runtime is
  `wasm-backend-core`, in
  [rust-wasm-core-interchange](https://github.com/AJayClauGermany/rust-wasm-core-interchange),
  pinned by `rev` in `Cargo.toml`. Change what modules can do there first.
- `guest-js/`: the frontend API. `dist-js/` is its compiled form and
  committed, because the package is installed from git: run `pnpm build`.
- `cli/`: the `wasm-backend` command and its templates.
- `wit/backend.wit` must equal the core's copy; a test compares them.

```sh
rustup target add wasm32-wasip2 wasm32-unknown-unknown
cargo test                          # builds the guests in tests/fixtures
cargo clippy --all-targets -- -D warnings && cargo fmt --check
pnpm install && pnpm test           # types, the CLI, and that dist-js is up to date
```
