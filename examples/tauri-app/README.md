# tauri-plugin-wasm-backend example

A Tauri + Svelte app with a JavaScript WIT module (`wasm/greeter`) and a Rust
Extism module (`wasm/stats`).

The page calls both, shows what they emit, and lists all modules with buttons
to reload, disable and enable them. Everything about the modules is in
`src-tauri/tauri.conf.json`; the host command they use is in
`src-tauri/src/lib.rs`.

## Running

```sh
pnpm install
pnpm tauri dev   # then edit wasm/greeter/index.js
```

The app uses the plugin and its npm package from this repository
(`file:../../`). pnpm copies the package when it installs it: after changing
`guest-js/` or `cli/`, run `pnpm build` at the repository root and
`pnpm install` here again.

## Recommended IDE Setup

[VS Code](https://code.visualstudio.com/) + [Svelte](https://marketplace.visualstudio.com/items?itemName=svelte.svelte-vscode) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer).

