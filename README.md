# Tauri Plugin wasm-backend

Write parts of your Tauri backend as **WebAssembly modules**: hot reloaded
while you develop, sandboxed by capabilities, and called from the frontend
the same way as Rust commands.

- **Fast iteration.** A one-line change to a Rust command means recompiling
  and restarting the app. A module is rebuilt and swapped into the running
  app instead, in about a second for JavaScript, and the frontend keeps its
  state.
- **Safe plugins.** Let users extend your app with code you didn't write.
  A module can compute and log, and do nothing else until you list it: which
  functions of your app it may call, which events it may emit, how much
  memory and time it gets.

Modules are written in JavaScript, Rust, or
[any language](docs/reference.md#command-line) that compiles to a
[WIT component](https://component-model.bytecodealliance.org/) or an
[Extism](https://extism.org) plugin. It runs on Windows, macOS and Linux
([why not mobile](#platform-notes)).

## Quick start

In a Tauri 2 app whose frontend has a `package.json`
(`npm create tauri-app@latest` makes one):

**1. Add the plugin.** It isn't on crates.io or npm yet, so both halves come
from this repository:

```sh
cargo add --manifest-path src-tauri/Cargo.toml tauri-plugin-wasm-backend --git https://github.com/AJayClauGermany/tauri-plugin-wasm-backend
npm install github:AJayClauGermany/tauri-plugin-wasm-backend
```

**2. Register it** in `src-tauri/src/lib.rs`:

```rust
tauri::Builder::default()
    .plugin(tauri_plugin_wasm_backend::init())
```

and let debug builds optimize dependencies, among them the WASM compiler, in
`src-tauri/Cargo.toml`. The first build takes a few minutes longer; without
it, *every* reload can take half a minute.

```toml
[profile.dev.package."*"]
opt-level = 2
```

**3. Create a module.** This writes `wasm/greeter` and wires it into
`tauri.conf.json`, the app's permissions and the `package.json` scripts,
listing each change:

```sh
npx wasm-backend new greeter     # or, in Rust: npx wasm-backend new greeter --rust
npm install
```

**4. Call it** from the frontend:

```ts
import { module } from 'tauri-plugin-wasm-backend-api'

console.log(await module('greeter').greet({ name: 'Ada' }))
```

**5. Start the app** with `npm run tauri dev`, then edit
`wasm/greeter/index.js` and call it again. The terminal shows the rebuild and
the reload.

If something doesn't work, `npx wasm-backend check` says what is missing.

## What you just made

A module is a directory in `wasm/` with two files that matter:

```wit
// wasm/greeter/wit/world.wit: the commands, and their types
world greeter {
  include tauri:backend/module@0.1.0;    // what the app offers modules

  export greet: func(name: string) -> string;
  export divide: func(a: f64, b: f64) -> result<f64, string>;
}
```

```js
// wasm/greeter/index.js: what they do
import { emit } from 'tauri:backend/host@0.1.0'

export function greet(name) {
  console.log('greeting', name)                              // the app's log
  emit('greeter://greeted', JSON.stringify({ name }))        // a Tauri event
  return `Hello, ${name}, from WebAssembly!`
}

export function divide(a, b) {
  if (b === 0) throw 'division by zero'                      // rejects the promise
  return a / b
}
```

and an entry in `src-tauri/tauri.conf.json` that says what it may do:

```json
"plugins": {
  "wasm-backend": {
    "modules": {
      "greeter": { "capabilities": { "events": { "emit": ["greeter://*"] } } }
    }
  }
}
```

[How it works](docs/how-it-works.md) shows how the parts connect.

## Next steps

### Let modules call your app

Anything a module should do beyond computing is a function you write in Rust
and give a name, a **host command**:

```rust
#[derive(serde::Deserialize)]
struct GetNote { id: u32 }

tauri::Builder::default().plugin(
    tauri_plugin_wasm_backend::Builder::new()
        .host_command("get_note", |ctx, args: GetNote| {
            // `ctx.app` is the AppHandle, `ctx.module` who is asking.
            ctx.app.state::<Notes>().get(args.id).ok_or("no such note")
        })
        .build(),
)
```

Allow it with `"hostCommands": ["get_note"]` in the module's capabilities,
and call it with `invoke('get_note', JSON.stringify({ id: 7 }))` from
`tauri:backend/host`, or as a
[typed function](docs/reference.md#typed-host-commands) that is checked when
the module loads.

### Typed calls from the frontend

With `"typescriptOutDir": "../src/wasm"` in the plugin's configuration (new
modules set it when the app has a `tsconfig.json`), a debug build of the app
writes a typed client for each module, and rewrites it when the module
changes. Commit these files, as release builds don't write them:

```ts
import { greeter } from './wasm/greeter'

await greeter.divide(1, 2) // Promise<number>
```

### Call modules from Rust

```rust
use tauri_plugin_wasm_backend::WasmBackendExt;

let greeting: String = app
    .wasm_backend()
    .call_async("greeter", "greet", serde_json::json!({ "name": "Ada" }))
    .await?;
```

### Plugins from third parties

[Third-party plugins](docs/third-party-plugins.md) goes through it: a
directory users drop `.wasm` files into, what each may do, and asking the user
first.

## Documentation

| | |
|---|---|
| [How it works](docs/how-it-works.md) | The parts, what happens on a call and on a reload, and troubleshooting |
| [Third-party plugins](docs/third-party-plugins.md) | A sandboxed plugin system, step by step |
| [Reference](docs/reference.md) | Types, errors, state, capabilities, permissions, Extism, the command line |
| [AGENTS.md](AGENTS.md) | The same for AI agents: rules, commands and how to verify a change. Point yours to `node_modules/tauri-plugin-wasm-backend-api/AGENTS.md` |
| [Example app](examples/tauri-app) | Svelte, a JavaScript module, a Rust Extism module, and a module manager |

Not using Tauri? The runtime is a library of its own,
[rust-wasm-core-interchange](https://github.com/AJayClauGermany/rust-wasm-core-interchange),
for any Rust program, and through a C interface for other languages. Modules
run unchanged in all of them.

## Platform notes

Modules are compiled to native code when they are loaded, which works on
desktop platforms. iOS forbids it, and mobile is not supported yet.

## License

Licensed under the [Apache License, Version 2.0 with LLVM Exceptions](LICENSE) (`Apache-2.0 WITH LLVM-exception`).
