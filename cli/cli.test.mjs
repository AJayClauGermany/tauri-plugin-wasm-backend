import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

const repository = fileURLToPath(new URL('..', import.meta.url))
const bin = join(repository, 'cli/index.mjs')

/** What `create-tauri-app` generates, as far as the CLI looks at it. */
function app(t, files = {}) {
  const root = mkdtempSync(join(tmpdir(), 'wasm-backend-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const defaults = {
    'package.json': {
      name: 'app',
      scripts: { dev: 'vite', build: 'tsc && vite build' },
      dependencies: { 'tauri-plugin-wasm-backend-api': '*' }
    },
    'src-tauri/tauri.conf.json': {
      build: { beforeDevCommand: 'npm run dev', beforeBuildCommand: 'npm run build' },
      bundle: { active: true }
    },
    'src-tauri/capabilities/default.json': { identifier: 'default', permissions: ['core:default'] },
    'src-tauri/Cargo.toml': '[dependencies]\ntauri-plugin-wasm-backend = "0.1"\n[profile.dev.package."*"]\nopt-level = 2\n',
    'src-tauri/src/lib.rs': 'tauri_plugin_wasm_backend::init()'
  }
  for (const [path, content] of Object.entries({ ...defaults, ...files })) {
    if (content === null) continue
    mkdirSync(dirname(join(root, path)), { recursive: true })
    writeFileSync(join(root, path), typeof content === 'string' ? content : JSON.stringify(content, null, 2) + '\n')
  }
  const run = (...args) => {
    const { status, stdout, stderr } = spawnSync(process.execPath, [bin, ...args], { cwd: root, encoding: 'utf8' })
    return { status, output: stdout + stderr }
  }
  const json = (path) => JSON.parse(readFileSync(join(root, path), 'utf8'))
  const installComponentizer = () => {
    mkdirSync(join(root, 'node_modules'), { recursive: true })
    symlinkSync(join(repository, 'node_modules/componentize-qjs'), join(root, 'node_modules/componentize-qjs'), 'dir')
  }
  return { root, run, json, installComponentizer }
}

function isRunning(pid) {
  try {
    return process.kill(pid, 0)
  } catch {
    return false
  }
}

async function until(condition, what) {
  for (let i = 0; i < 300; i++) {
    if (condition()) return
    await new Promise((r) => setTimeout(r, 100))
  }
  assert.fail(`timed out waiting for ${what()}`)
}

test('`new` wires a module into the app', (t) => {
  const { root, run, json } = app(t)
  const { status, output } = run('new', 'greeter')
  assert.equal(status, 0, output)
  assert.match(readFileSync(join(root, 'wasm/greeter/wit/world.wit'), 'utf8'), /^package app:greeter;/)

  const conf = json('src-tauri/tauri.conf.json')
  assert.deepEqual(conf.plugins['wasm-backend'].modules, {
    greeter: { capabilities: { events: { emit: ['greeter://*'] } } }
  })
  assert.deepEqual(conf.bundle, { active: true, resources: { '../wasm/dist/': 'wasm/' } })
  // The directory survives a clone, even if the app ignores every `dist`.
  writeFileSync(join(root, '.gitignore'), 'dist\n')
  writeFileSync(join(root, 'wasm/dist/greeter.wasm'), '')
  mkdirSync(join(root, 'wasm/greeter/wit/deps/tauri-backend'), { recursive: true })
  writeFileSync(join(root, 'wasm/greeter/wit/deps/tauri-backend/backend.wit'), '')
  spawnSync('git', ['init', '-q'], { cwd: root })
  const files = spawnSync('git', ['ls-files', '-o', '--exclude-standard', 'wasm'], { cwd: root, encoding: 'utf8' }).stdout
  assert.deepEqual(files.trim().split('\n').sort(), [
    'wasm/.gitignore',
    'wasm/dist/.gitignore',
    'wasm/greeter/index.js',
    'wasm/greeter/wit/world.wit'
  ])
  assert.deepEqual(json('src-tauri/capabilities/default.json').permissions, ['core:default', 'wasm-backend:default'])
  const pkg = json('package.json')
  assert.deepEqual(pkg.scripts, { dev: 'wasm-backend dev "vite"', build: 'wasm-backend build && tsc && vite build' })
  assert.ok(pkg.devDependencies['componentize-qjs'])

  // A second module only adds itself.
  assert.equal(run('new', 'stats').status, 0)
  assert.deepEqual(json('package.json'), pkg)
  const after = json('src-tauri/tauri.conf.json')
  assert.deepEqual(Object.keys(after.plugins['wasm-backend'].modules), ['greeter', 'stats'])
  assert.deepEqual(json('src-tauri/capabilities/default.json').permissions, ['core:default', 'wasm-backend:default'])

  // Existing modules are never overwritten.
  assert.match(run('new', 'greeter').output, /already exists/)
})

test('`check` says what is missing, and `--fix` what remains', (t) => {
  const { root, run } = app(t, { 'src-tauri/src/lib.rs': 'fn main() {}', 'wasm/greeter/index.js': '' })
  const before = run('check')
  assert.equal(before.status, 1)
  for (const part of ['tauri_plugin_wasm_backend::init()', 'wasm-backend:default', '"greeter"', 'componentize-qjs']) {
    assert.ok(before.output.includes(part), `${part} in ${before.output}`)
  }
  const fixed = run('check', '--fix')
  assert.equal(fixed.status, 1)
  // Rust code and installing packages are left to the developer.
  const remaining = fixed.output.slice(fixed.output.indexOf('Missing:'))
  assert.equal(remaining.match(/^- /gm).length, 2, remaining)
  assert.match(remaining, /tauri_plugin_wasm_backend::init\(\)/)
  assert.match(remaining, /npm install/)

  writeFileSync(join(root, 'src-tauri/src/lib.rs'), 'tauri_plugin_wasm_backend::init()')
  cpSync(join(repository, 'node_modules/componentize-qjs/package.json'), join(root, 'node_modules/componentize-qjs/package.json'))
  writeFileSync(join(root, 'node_modules/componentize-qjs/index.js'), '')
  const done = run('check')
  assert.equal(done.status, 0, done.output)
})

test('a configuration with comments is explained, not rewritten', (t) => {
  const conf = '{\n  // JSON5\n  "build": {}\n}\n'
  const { root, run } = app(t, { 'src-tauri/tauri.conf.json': conf })
  const { status, output } = run('new', 'greeter')
  assert.equal(status, 0, output)
  assert.equal(readFileSync(join(root, 'src-tauri/tauri.conf.json'), 'utf8'), conf)
  assert.match(output, /"modules": \{ "greeter"/)
  assert.match(output, /"resources"/)
})

test('a module in the configuration that has no source is reported', (t) => {
  const { run } = app(t, {
    'src-tauri/tauri.conf.json': { plugins: { 'wasm-backend': { modules: { greter: {}, vendored: { path: 'x.wasm' } } } } }
  })
  const { output } = run('check')
  assert.match(output, /there is no wasm\/greter/)
  assert.doesNotMatch(output, /`vendored`/)
})

test('mistakes on the command line are explained', (t) => {
  const { run } = app(t)
  for (const name of ['Greeter', 'my_module', '../x', 'list', '1st']) {
    const { status, output } = run('new', name)
    assert.equal(status, 1)
    assert.match(output, /can't be the name of a module/)
  }
  assert.match(run('biuld').output, /unknown command `biuld`/)
  assert.match(run('new', 'x', '--typescript').output, /unknown option --typescript/)
  assert.match(run('build', 'nope').output, /there is no module `nope`/)
  const outside = spawnSync(process.execPath, [bin, 'check'], { cwd: tmpdir(), encoding: 'utf8' })
  assert.match(outside.stdout, /is not in a Tauri app/)
})

test('modules are built, and rebuilt on change', async (t) => {
  const { root, run, installComponentizer } = app(t)
  installComponentizer()
  assert.equal(run('new', 'greeter').status, 0)
  writeFileSync(join(root, 'wasm/shared.js'), 'export const name = "shared"\n')
  const entry = join(root, 'wasm/greeter/index.js')
  const source = readFileSync(entry, 'utf8')
  writeFileSync(entry, `import { name } from '../shared.js'\n${source}`)
  const built = run('build', 'greeter')
  assert.equal(built.status, 0, built.output)
  const out = join(root, 'wasm/dist/greeter.wasm')
  const first = readFileSync(out)
  assert.equal(first.subarray(0, 4).toString('latin1'), '\0asm')

  // A broken module fails the build and leaves the last good one in place.
  writeFileSync(entry, 'export function greet( {')
  const broken = run('build')
  assert.equal(broken.status, 1)
  assert.match(broken.output, /failed to build greeter/)
  assert.deepEqual(readFileSync(out), first)

  let output = ''
  const dev = spawn(process.execPath, [bin, 'dev', `"${process.execPath}" -e "console.log('serving', process.pid); setInterval(() => {}, 1e3)"`], { cwd: root })
  t.after(() => dev.kill())
  dev.stdout.on('data', (data) => (output += data))
  await until(() => output.includes('serving'), () => `the dev server:\n${output}`)
  const rebuilt = async (what, text) => {
    await until(() => readFileSync(out).includes(text), () => `a rebuild after ${what}:\n${output}`)
  }
  // Editors save by replacing the file, or by writing into it.
  for (const text of ['Replaced once', 'Replaced twice']) {
    writeFileSync(`${entry}~`, source.replace('Hello', text))
    renameSync(`${entry}~`, entry)
    await rebuilt(text, text)
  }
  writeFileSync(entry, source.replace('Hello', 'Written'))
  await rebuilt('writing', 'Written')
  mkdirSync(join(root, 'wasm/greeter/lib'))
  writeFileSync(join(root, 'wasm/greeter/lib/name.js'), 'export const name = "In a new directory"\n')
  writeFileSync(entry, `import { name } from './lib/name.js'\n${source.replace('Hello', '${name}')}`)
  await rebuilt('adding a file', 'In a new directory')
  writeFileSync(join(root, 'wasm/greeter/lib/name.js'), 'export const name = "In a changed file"\n')
  await rebuilt('changing it', 'In a changed file')
  assert.deepEqual(readdirSync(join(root, 'wasm/dist')).sort(), ['.gitignore', 'greeter.wasm'])

  // A module added meanwhile is built too.
  assert.equal(run('new', 'late').status, 0)
  await until(() => existsSync(join(root, 'wasm/dist/late.wasm')), () => `the new module:\n${output}`)

  // Stopping it stops the dev server too, instead of leaving its port in use.
  const server = Number(/serving (\d+)/.exec(output)[1])
  assert.ok(isRunning(server))
  dev.kill()
  await until(() => !isRunning(server), () => 'the dev server to stop')
})

test('Rust modules are built', (t) => {
  const { root, run } = app(t)
  if (spawnSync('cargo', ['--version']).status !== 0) return t.skip('needs cargo')
  assert.equal(run('new', 'crunch', '--rust').status, 0)
  // The configured target decides, and one that isn't installed is explained.
  const manifest = join(root, 'wasm/crunch/Cargo.toml')
  const original = readFileSync(manifest, 'utf8')
  writeFileSync(manifest, `${original}\n[package.metadata.wasm-backend]\ntarget = "wasm32v1-none"\n`)
  assert.match(run('build').output, /rustup target add wasm32v1-none/)
  writeFileSync(manifest, original)
  const { status, output } = run('build')
  if (output.includes('rustup target add')) return t.skip('needs the wasm32-unknown-unknown target')
  assert.equal(status, 0, output)
  assert.ok(existsSync(join(root, 'wasm/dist/crunch.wasm')))
})

test('the committed dist-js is what guest-js compiles to', () => {
  const read = () => readdirSync(join(repository, 'dist-js')).map((f) => [f, readFileSync(join(repository, 'dist-js', f), 'utf8')])
  const committed = read()
  const rollup = join(repository, 'node_modules/rollup/dist/bin/rollup')
  const { status, stderr } = spawnSync(process.execPath, [rollup, '-c'], { cwd: repository, encoding: 'utf8' })
  assert.equal(status, 0, stderr)
  assert.deepEqual(read(), committed, 'commit the rebuilt dist-js')
})
