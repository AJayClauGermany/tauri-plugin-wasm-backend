# How it works

## The parts

```text
 your Tauri app
┌─────────────────────────────────────────────────────────────────────────┐
│  frontend                            Rust                               │
│  module('greeter').greet({ name })   app.wasm_backend().call_async(…)   │
│      │ ▲                                 │ ▲                            │
│      │ │ promise                         │ │ Result                     │
│   ── ▼ │ ─── permissions ───             │ │                            │
│  ┌───────────────────────────────────────▼─┴─────────────────────────┐  │
│  │ tauri-plugin-wasm-backend: loads, runs, watches and stops modules │  │
│  └─────┬─────────────────────────────────────▲───────────────────────┘  │
│        │ command + arguments                 │ emit, host commands,     │
│        │                                  capabilities    state, log    │
│  ┌─────▼─────────────────────────────────────┴───────────────────────┐  │
│  │ greeter.wasm: its own memory. No files, no network, and nothing   │  │
│  │ of the app but what its capabilities grant                        │  │
│  └───────────────────────────────────────────────────────────────────┘  │
└─────────────────────────────────────────────────────────────────────────┘
```

| Word                | Meaning                                                                                                             |
|---------------------|---------------------------------------------------------------------------------------------------------------------|
| **module**          | A `.wasm` file the app runs under a name. App modules are yours; *external plugins* come from a directory           |
| **command**         | A function a module exports. The frontend and Rust call it by module and name                                       |
| **host command**    | The opposite direction: a Rust function of the app, registered with a name, that modules may call                   |
| **capabilities**    | What one module may reach: host commands, events, state, files, network, limits. Empty by default                   |
| **permissions**     | What a *window* may ask the plugin for: Tauri's own mechanism, in `src-tauri/capabilities/*.json`                   |
| **state store**     | A small key-value store per module, on disk. A module's *memory* is gone after a reload or a crash; this isn't      |
| **WIT**             | The language that describes a module's functions and types (`wit/world.wit`)                                        |

Two checks, one in each direction, and they are easy to mix up: *permissions*
decide what the frontend may call, *capabilities* what a module may do.

## What happens on a call

1. `module('greeter').greet({ name: 'Ada' })` sends the module, the command
   and the arguments to the plugin over Tauri's IPC.
2. The window needs the `wasm-backend:allow-invoke` permission (part of
   `wasm-backend:default`). Your own modules are then callable, unless their
   configuration says `"expose": false`; external plugins need a scope entry.
3. The arguments are matched to the parameters by name and converted to their
   WIT types. What doesn't fit is rejected here, before the module runs.
4. The command runs on a background thread. A module runs one call at a time:
   others wait for it. Different modules run in parallel.
5. Whatever it asks of the app on the way (`emit`, a host command, its state)
   is checked against its capabilities.
6. Its result resolves the promise; an `err` rejects it. If it crashes, or
   runs out of time or memory, the promise rejects with a `WasmBackendError`,
   and the module starts afresh for the next call. The app is not affected.

## What happens when you save a file

1. `wasm-backend dev`, started by `tauri dev` through `beforeDevCommand`,
   rebuilds the module into `wasm/dist/<name>.wasm`. If the build fails, it
   says why, and nothing else happens: the running version stays.
2. The app sees the new file, checks its imports against the capabilities, and
   compiles it while the old version keeps answering calls. If it can't be
   loaded, the old version stays, and `wasm-backend://module-error` says why.
3. The new version takes over. Its memory is fresh, its state store is the
   same, and `wasm-backend://module-reloaded` is emitted.
4. If the module's functions changed, its TypeScript bindings are rewritten,
   and the frontend's dev server picks that up.

Changing `tauri.conf.json` or Rust code still rebuilds and restarts the app,
as `tauri dev` always does.

## In a release build

`wasm-backend build` runs before the frontend is built
(`beforeBuildCommand`), and `bundle.resources` puts `wasm/dist` into the app
as `wasm/`. Modules are loaded from there, and not watched.

## Troubleshooting

`npx wasm-backend check` finds what is missing in the setup. The app's log has
the rest: in debug builds the plugin writes to the terminal (lines starting
with `[wasm_backend]`) unless the app has a logger. `listInactiveModules()`
lists the modules that aren't running, each with the reason.

| What you see                                                    | Why, and what to do                                                                                                                     |
|-----------------------------------------------------------------|-----------------------------------------------------------------------------------------------------------------------------------------|
| `wasm-backend.invoke not allowed`                               | The window lacks the permission: add `"wasm-backend:default"` to `src-tauri/capabilities/default.json`                                  |
| `there is no WASM module named …`                               | It isn't in the configuration, or is spelled differently there                                                                          |
| `WASM module … is not loaded (can't read …)`                    | It isn't built yet, or (in a release build) not bundled                                                                                 |
| `not allowed to invoke host command …`, `… not allowed to emit` | The module's capabilities don't list it                                                                                                 |
| `resource path ../wasm/dist doesn't exist` from cargo           | The directory is missing in this checkout: `npx wasm-backend check --fix`, and commit `wasm/dist/.gitignore`                            |
| Reloads take many seconds                                       | The WASM compiler itself is unoptimized: add `[profile.dev.package."*"]` with `opt-level = 2` to `src-tauri/Cargo.toml`                 |
| An error loses its value, and the module its memory             | It was thrown in a function declared without a `result`, which is a crash: declare it `-> result<T, string>`                            |
| A counter goes back to 0 after each edit                        | Memory is fresh after a reload: use the [state store](reference.md#host-api)                                                            |
| `fetch`, `setTimeout` or a Node module is not defined           | Modules run in a sandbox, not a browser or Node: offer it as a host command                                                             |
| A host command that calls its own caller fails (`reentrant`)    | The module is still busy with the call that led there: return the value instead, or emit an event                                       |
