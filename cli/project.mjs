// The Tauri app the CLI works on, and what a module directory is.

import { existsSync, mkdirSync, readFileSync, readdirSync, renameSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'

/** A mistake to explain, not a crash to trace. */
export class UserError extends Error {}

/** On stdout: `tauri dev` doesn't show the stderr of `beforeDevCommand`. */
export function log(message) {
  console.log(`[wasm] ${message}`)
}

/** What a new module may be called: a WIT package name, a crate name and a file name. */
export const MODULE_NAME = /^[a-z][a-z0-9]*(-[a-z][a-z0-9]*)*$/

export class Project {
  constructor(root) {
    this.root = root
    this.wasmDir = join(root, 'wasm')
    this.distDir = join(this.wasmDir, 'dist')
    this.tauriDir = join(root, 'src-tauri')
  }

  /** The directories in wasm/ that hold a module. */
  modules() {
    if (!existsSync(this.wasmDir)) return []
    return readdirSync(this.wasmDir, { withFileTypes: true })
      .filter((d) => d.isDirectory() && !['dist', 'target', 'node_modules'].includes(d.name))
      .map((d) => describe(d.name, join(this.wasmDir, d.name)))
      .filter((m) => m !== null)
  }

  module(name) {
    const module = this.modules().find((m) => m.name === name)
    if (module) return module
    const known = this.modules().map((m) => m.name)
    throw new UserError(
      `there is no module \`${name}\` in ${this.wasmDir} (${known.length ? `it has: ${known.join(', ')}` : 'it has none yet: `wasm-backend new <name>`'})`
    )
  }
}

/** A module directory has a Cargo.toml (Rust) or an index.js (JavaScript). */
function describe(name, dir) {
  const manifest = join(dir, 'Cargo.toml')
  if (existsSync(manifest)) return { name, dir, language: 'rust', entry: manifest }
  const entry = ['index.js', 'index.mjs'].map((f) => join(dir, f)).find(existsSync)
  return entry ? { name, dir, language: 'js', entry } : null
}

/** The closest directory, from here upwards, that has a `src-tauri` or `wasm` one. */
export function findProject(from = process.cwd()) {
  for (let dir = resolve(from); ; dir = dirname(dir)) {
    if (['src-tauri', 'wasm'].some((d) => existsSync(join(dir, d)))) return new Project(dir)
    if (dirname(dir) === dir) {
      throw new UserError(`${from} is not in a Tauri app: no \`src-tauri\` (or \`wasm\`) directory here or above`)
    }
  }
}

export function readText(path) {
  return existsSync(path) ? readFileSync(path, 'utf8') : null
}

/** Atomic, so that nothing (the app's hot reload, say) reads half a file. */
export function writeFile(path, content) {
  mkdirSync(dirname(path), { recursive: true })
  const tmp = `${path}.${process.pid}.tmp`
  writeFileSync(tmp, content)
  renameSync(tmp, path)
}

/**
 * Parsed JSON file: `null` if it doesn't exist, `undefined` if it isn't
 * strict JSON (Tauri also accepts JSON5, which we'd lose the comments of).
 */
export function readJson(path) {
  const text = readText(path)
  if (text === null) return null
  try {
    return JSON.parse(text)
  } catch {
    return undefined
  }
}

/** Write JSON with the indentation the file had. */
export function writeJson(path, value) {
  const before = readText(path) ?? ''
  const indent = /^([ \t]+)"/m.exec(before)?.[1] ?? '  '
  writeFile(path, JSON.stringify(value, null, indent) + (before.endsWith('\n') || !before ? '\n' : ''))
}
