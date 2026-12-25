// `wasm-backend new`: a module from a template, wired into the app.

import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join, relative } from 'node:path'
import { fileURLToPath } from 'node:url'
import { check } from './check.mjs'
import { MODULE_NAME, UserError, log, writeFile } from './project.mjs'

const TEMPLATES = fileURLToPath(new URL('./templates', import.meta.url))

/** Names that are keywords in WIT, or that crates or wasm/ already use. */
const RESERVED = new Set(
  `as async bool borrow char constructor dist enum export f32 f64 flags from func future import include interface list
  map option own package record resource result s16 s32 s64 s8 static stream string target tuple type u16 u32 u64 u8 use
  variant with world alloc core std test build`.split(/\s+/)
)

export async function create(project, name, language) {
  if (!MODULE_NAME.test(name) || RESERVED.has(name)) {
    throw new UserError(
      `\`${name}\` can't be the name of a module: use lowercase words separated by dashes, like \`my-module\`${RESERVED.has(name) ? ' (this one is a reserved word)' : ''}`
    )
  }
  const dir = join(project.wasmDir, name)
  if (existsSync(dir)) throw new UserError(`${dir} already exists`)

  const template = join(TEMPLATES, language)
  for (const file of readdirSync(template, { recursive: true, withFileTypes: true })) {
    if (!file.isFile()) continue
    const from = join(file.parentPath ?? file.path, file.name)
    // `Cargo.toml.template`: cargo looks at every Cargo.toml in a git dependency.
    const to = join(dir, relative(template, from)).replace(/\.template$/, '')
    writeFile(to, readFileSync(from, 'utf8').replaceAll('{{name}}', name))
  }
  log(`created ${relative(project.root, dir)}`)
  return check(project, { fix: true, created: name })
}
