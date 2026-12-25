// Compiles modules to wasm/dist/<name>.wasm.

import { spawn, spawnSync } from 'node:child_process'
import { existsSync, readFileSync, readdirSync, statSync, watch } from 'node:fs'
import { createRequire } from 'node:module'
import { join, relative } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { UserError, log, readText, writeFile } from './project.mjs'

const BACKEND_WIT = fileURLToPath(new URL('../wit/backend.wit', import.meta.url))

/** Build one module. Problems are logged; the result says if it worked. */
export async function build(project, module) {
  const started = Date.now()
  try {
    provideWit(module)
    const bytes = await (module.language === 'rust' ? buildRust(project, module) : buildJs(project, module))
    const out = join(project.distDir, `${module.name}.wasm`)
    writeFile(out, bytes)
    log(`built ${relative(project.root, out)} (${Math.round(bytes.length / 1024)} KiB) in ${Date.now() - started} ms`)
    return true
  } catch (e) {
    log(`failed to build ${module.name}: ${e?.message ?? e}`)
    return false
  }
}

export async function buildAll(project) {
  const modules = project.modules()
  if (modules.length === 0) log(`no modules in ${project.wasmDir}: create one with \`wasm-backend new <name>\``)
  const built = await Promise.all(modules.map((m) => build(project, m)))
  return built.every(Boolean)
}

/** Rebuild modules when their sources change, including modules added later. */
export function watchAll(project) {
  const watched = new Set()
  const add = (module) => {
    watched.add(module.name)
    let timer
    let building = Promise.resolve()
    watchTree(module.dir, () => {
      clearTimeout(timer)
      timer = setTimeout(() => {
        // One build at a time; a change during a build queues another one.
        building = building.then(() => existsSync(module.entry) && build(project, module))
      }, 50)
    })
  }
  project.modules().forEach(add)
  if (existsSync(project.wasmDir)) {
    watch(project.wasmDir, () => {
      // Files of a new module may still be being written.
      setTimeout(() => {
        const modules = project.modules()
        for (const name of watched) if (!modules.some((m) => m.name === name)) watched.delete(name)
        for (const module of modules) {
          if (watched.has(module.name)) continue
          add(module)
          build(project, module)
        }
      }, 200)
    })
  }
}

/**
 * Call `onChange` when a source file below `root` changes. Watches every
 * directory rather than using `recursive`: on Linux, that loses a file once
 * an editor has saved it by replacing it.
 */
function watchTree(root, onChange) {
  const watchers = new Map()
  const add = (dir) => {
    watchers.get(dir)?.close()
    watchers.delete(dir)
    if (!statSync(dir, { throwIfNoEntry: false })?.isDirectory()) return
    const watcher = watch(dir, (_event, name) => {
      const path = join(dir, name ?? '')
      if (isOutput(relative(root, path))) return
      // A directory that is new, or gone.
      if (name && (watchers.has(path) || statSync(path, { throwIfNoEntry: false })?.isDirectory())) add(path)
      onChange()
    })
    // The directory was deleted.
    watcher.on('error', () => watcher.close())
    watchers.set(dir, watcher)
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name)
      if (entry.isDirectory() && !isOutput(relative(root, path))) add(path)
    }
  }
  add(root)
}

/** What builds write into a module's directory. */
function isOutput(file) {
  const f = file.replaceAll('\\', '/')
  return /^(target|node_modules)(\/|$)/.test(f) || f.startsWith('wit/deps/tauri-backend') || f === 'Cargo.lock'
}

/** Give the module the `tauri:backend` WIT package, if its world uses it. */
function provideWit(module) {
  const wit = join(module.dir, 'wit')
  if (!usesBackendWit(wit)) return
  const target = join(wit, 'deps', 'tauri-backend', 'backend.wit')
  const current = readFileSync(BACKEND_WIT, 'utf8')
  // Only when it differs: writing it triggers cargo rebuilds.
  if (readText(target) !== current) writeFile(target, current)
}

function usesBackendWit(dir) {
  if (!existsSync(dir)) return false
  return readdirSync(dir)
    .filter((f) => f.endsWith('.wit'))
    .some((f) => readFileSync(join(dir, f), 'utf8').includes('tauri:backend/'))
}

/** Where the app has `componentize-qjs` installed, if it does. */
export function findComponentizer(project) {
  try {
    return createRequire(join(project.root, 'package.json')).resolve('componentize-qjs')
  } catch {
    return null
  }
}

async function buildJs(project, module) {
  const path = findComponentizer(project)
  if (!path) {
    throw new UserError('JavaScript modules are compiled by `componentize-qjs`: add it to your devDependencies (npm install -D componentize-qjs)')
  }
  const { componentize } = await import(pathToFileURL(path))
  const { component } = await componentize({
    witPath: join(module.dir, 'wit'),
    jsSource: readFileSync(module.entry, 'utf8'),
    jsPath: module.entry,
    // Modules can import the app's npm packages and share files in wasm/.
    moduleRoot: project.root,
    // The app hosts WASI 0.2 components.
    sync: true,
    // The small runtime compiles twice as fast, so reloads do too.
    optSize: true
  })
  return component
}

/**
 * The Rust target of a module: `wasm32-unknown-unknown` (no WASI, so nothing
 * to reach but the app) unless its Cargo.toml says otherwise:
 *
 *     [package.metadata.wasm-backend]
 *     target = "wasm32-wasip2"
 */
export function rustTarget(module) {
  const section = /^\[package\.metadata\.wasm-backend\]([^[]*)/m.exec(readFileSync(module.entry, 'utf8'))?.[1]
  return /^\s*target\s*=\s*["']([^"']+)["']/m.exec(section ?? '')?.[1] ?? 'wasm32-unknown-unknown'
}

/** Whether rustc can build for the target. */
export function hasRustTarget(target, cwd) {
  const { status, stdout } = spawnSync('rustc', ['--print', 'target-libdir', '--target', target], { cwd, encoding: 'utf8' })
  // Without a rustc to ask, let cargo explain.
  return status !== 0 || existsSync(stdout.trim())
}

async function buildRust(project, module) {
  const target = rustTarget(module)
  if (!hasRustTarget(target, module.dir)) {
    throw new UserError(`Rust can't build for ${target} yet: run \`rustup target add ${target}\``)
  }
  const output = await cargo(
    ['build', '--release', '--target', target, '--target-dir', targetDir(project), '--message-format=json-render-diagnostics'],
    module.dir
  )
  // Cargo says what it built and where, whatever the crate is called.
  const file = output
    .split('\n')
    .filter((line) => line.startsWith('{'))
    .map((line) => JSON.parse(line))
    .filter((m) => m.reason === 'compiler-artifact')
    .flatMap((m) => m.filenames)
    .findLast((f) => f.endsWith('.wasm'))
  if (!file) {
    throw new UserError(`cargo built no .wasm file: does ${module.name}/Cargo.toml have \`[lib] crate-type = ["cdylib"]\`?`)
  }
  return readFileSync(file)
}

/** Out of the way of what watches or lists the app's sources, and shared by all modules. */
function targetDir({ tauriDir, wasmDir }) {
  return existsSync(tauriDir) ? join(tauriDir, 'target', 'wasm-modules') : join(wasmDir, 'target')
}

/** Run cargo, passing on what it says about the code, and return its stdout. */
function cargo(args, cwd) {
  return new Promise((ok, fail) => {
    let stdout = ''
    // Its stderr on our stdout; see `log`.
    const child = spawn('cargo', args, { cwd, stdio: ['ignore', 'pipe', 'pipe'] })
    child.stdout.setEncoding('utf8').on('data', (data) => (stdout += data))
    child.stderr.pipe(process.stdout, { end: false })
    child.on('error', (e) => fail(e.code === 'ENOENT' ? new UserError('`cargo` is not installed (https://rustup.rs)') : e))
    child.on('close', (code) => (code === 0 ? ok(stdout) : fail(new UserError(`cargo exited with ${code}`))))
  })
}
