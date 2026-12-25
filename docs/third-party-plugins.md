# Third-party plugins

Let users extend your app with `.wasm` files they drop into a directory,
without trusting the code: a plugin can call the functions you wrote for
plugins, and nothing else. The steps below build that up; stop where your app
has what it needs.

## 1. Decide what plugins can do

That is the interface of your plugin system, and it is made of **host
commands**. Make them about your app ("add a note"), not about the machine
("write a file"): then you never have to decide which files.

```rust
#[derive(serde::Deserialize)]
struct AddNote { text: String }

tauri_plugin_wasm_backend::Builder::new()
    .host_command("notes_list", |ctx, _: ()| Ok::<_, String>(ctx.app.state::<Notes>().titles()))
    .host_command("notes_add", |ctx, args: AddNote| {
        // The plugin's name comes from the app, not from the plugin.
        ctx.app.state::<Notes>().add(&ctx.module, args.text)
    })
```

Publish them as WIT, and plugin authors get types, while the app checks that
they fit when it loads a plugin
([typed host commands](reference.md#typed-host-commands)):

```wit
package notes:plugin-api;

interface notes {
  notes-list: func() -> list<string>;
  notes-add: func(text: string) -> result<_, string>;
}

/// What a plugin looks like.
world plugin {
  include tauri:backend/module-with-events@0.1.0;
  import notes;
  /// Called when the user runs the plugin.
  export run: func(selection: string) -> result<string, string>;
}
```

## 2. Load them from a directory

```jsonc
// src-tauri/tauri.conf.json, in "plugins": { "wasm-backend": …
"external": {
  "dir": "$APPDATA/plugins",               // each *.wasm file is a plugin named after the file
  "capabilities": {                        // what every plugin may do
    "hostCommands": ["notes_*"],
    "events": { "emit": ["plugin://$MODULE/*"], "listen": ["notes://changed"] },
    "state": ["*"]                         // its own store, no other plugin's
  }
}
```

- `$MODULE` is the plugin's name: `weather` may emit `plugin://weather/ready`,
  and can't pose as another plugin.
- Plugins get at most 30 seconds a call and 256 MiB of memory, unless you set
  `timeoutMs` and `memoryLimitMb` in the capabilities, or `limits` for all
  modules. Set `maxRestarts` too, so that one that keeps crashing is stopped.
- New files are loaded, and deleted ones unloaded, while the app runs if hot
  reload is on (as it is in debug builds). In a release build, turn it on
  with `"hotReload": true`, or call `app.wasm_backend().sync_external()` after
  your app installed a plugin.

## 3. Let the frontend run them

The frontend can't call external plugins until a permission says so:

```json
{
  "identifier": "wasm-backend:allow-invoke",
  "allow": [{ "module": "*", "command": "run" }]
}
```

```ts
const plugins = (await listModules()).filter((m) => m.external)
const result = await invokeModule<string>(plugins[0].name, 'run', { selection })
```

## 4. Choose which ones run

By name, by exact file, or differently for one of them:

```jsonc
"external": {
  "dir": "$APPDATA/plugins",
  "allow": ["official-*", "weather"],      // empty or missing: all but the denied ones
  "deny": ["official-legacy"],             // wins over `allow`
  "plugins": {
    "weather": {
      "capabilities": { "hostCommands": ["weather_*"] },  // replaces the shared ones
      "sha256": "2c26b46b…"                // only this build of it
    },
    "official-beta": { "enabled": false }
  }
}
```

## 5. Ask the user

When that isn't known in advance, a **load gate** decides in code. It is asked
before anything of a plugin is compiled or run, on every load and reload:

```rust
.load_gate(|app, request| {
    let approved = app.state::<ApprovedPlugins>();
    if !request.external || approved.contains(request.sha256) {
        Ok(())
    } else {
        Err("the user has not approved this plugin".into())
    }
})
```

Approve the hash, not the name: a changed file then asks again. The whole
flow:

1. The gate refuses the plugin.
2. Your settings page lists it, with what it would be allowed to do:

   ```ts
   const waiting = (await listInactiveModules()).filter((m) => m.reason === 'denied')
   // [{ name: 'weather', message: '… was refused: the user has not approved this plugin',
   //    sha256: '2c26b46b…', capabilities: { hostCommands: ['notes_*'], … }, … }]
   ```
3. The user agrees, your app stores the hash, and `enableModule('weather')`
   asks the gate again.

`disableModule(name)` switches a plugin off until the app restarts;
`Builder::remember_disabled(true)` keeps it off after that. The window with
the settings page needs the `wasm-backend:manage-modules` permission. The
[example app](../examples/tauri-app) has such a page.

## What the sandbox does and doesn't do

A module can't read the app's memory, touch files, open connections, start
processes or read environment variables, unless its capabilities (`wasi`,
`allowedHosts`) say so. A crash or an endless loop ends the call, not the app.

What remains is up to you:

- **Host commands run with your app's full rights.** Treat their arguments
  like input from the network: a `read_file(path)` command that takes any path
  gives plugins every file.
- **Plugin output is untrusted.** Don't put it into the page as HTML.
- **A wildcard grants what you add later.** `"notes_*"` includes the
  `notes_delete_all` you write next year.
- **Limits are per plugin**, and a plugin may use its whole share of CPU time
  while a call lasts.
