// `wasm-backend check`: everything an app needs for its modules to work, what
// of it is missing, and how to add it.

import { existsSync, readdirSync } from 'node:fs'
import { join, relative } from 'node:path'
import { findComponentizer, hasRustTarget, rustTarget } from './build.mjs'
import { log, readJson, readText, writeFile, writeJson } from './project.mjs'

const REPOSITORY = 'https://github.com/AJayClauGermany/tauri-plugin-wasm-backend'
const RESOURCES = { '../wasm/dist/': 'wasm/' }

/**
 * Print what is missing. With `fix`, first do what only touches JSON files
 * and wasm/; Rust code and dependencies are left to the developer.
 */
export function check(project, { fix = false, created } = {}) {
  if (fix) {
    // One at a time: a fix can be what the next step looks at.
    for (let i = 0; i < steps(project).length; i++) {
      const step = steps(project)[i]
      if (step.ok || !step.fix) continue
      const file = step.fix()
      log(`${relative(project.root, file)}: ${step.fixed}`)
    }
  }
  const missing = steps(project).filter((s) => !s.ok)
  const todo = missing.filter((s) => !s.tip)
  const print = ({ what, how }) => console.log(`\n- ${what}\n${how.replace(/^/gm, '    ')}`)

  if (todo.length > 0) {
    console.log(created ? '\nStill to do:' : '\nMissing:')
    todo.forEach(print)
  }
  const tips = missing.filter((s) => s.tip)
  if (tips.length > 0) {
    console.log('\nRecommended:')
    tips.forEach(print)
  }
  if (created) {
    console.log(`\nThen start the app as usual, and call the module from the frontend:

    import { module } from 'tauri-plugin-wasm-backend-api'
    await module('${created}').greet({ name: 'Ada' })
`)
    return 0
  }
  if (todo.length === 0) {
    const names = project.modules().map((m) => m.name)
    console.log(`${tips.length ? '\n' : ''}Everything is in place${names.length ? ` for ${names.join(', ')}` : ''}.`)
    return 0
  }
  if (!fix && todo.some((s) => s.fix)) console.log('\n`wasm-backend check --fix` does some of it for you.')
  return 1
}

/** Each step: what is needed, whether it's there, and how (or a `fix`) to add it. */
function steps(project) {
  const { root, tauriDir } = project
  const modules = project.modules()
  const confPath = join(tauriDir, 'tauri.conf.json')
  const conf = readJson(confPath)
  // JSON5 and TOML configurations are searched as text, and never edited.
  const confText = readText(confPath) ?? readText(join(tauriDir, 'tauri.conf.json5')) ?? readText(join(tauriDir, 'Tauri.toml')) ?? ''
  const plugin = conf?.plugins?.['wasm-backend'] ?? {}
  const pkgPath = join(root, 'package.json')
  const pkg = readJson(pkgPath)
  const cargo = readText(join(tauriDir, 'Cargo.toml')) ?? ''
  const rust = sources(join(tauriDir, 'src'))
  const manager = packageManager(root)

  const editConf = (edit) => () => {
    edit(conf)
    writeJson(confPath, conf)
    return confPath
  }
  const editPkg = (edit) => () => {
    edit(pkg)
    writeJson(pkgPath, pkg)
    return pkgPath
  }

  const list = [
    {
      what: 'Add the Rust side of the plugin',
      ok: cargo.includes('tauri-plugin-wasm-backend'),
      how: `cargo add --manifest-path src-tauri/Cargo.toml tauri-plugin-wasm-backend --git ${REPOSITORY}`
    },
    {
      what: 'Register the plugin in src-tauri/src/lib.rs',
      ok: rust.includes('tauri_plugin_wasm_backend'),
      how: 'tauri::Builder::default()\n    .plugin(tauri_plugin_wasm_backend::init())'
    },
    {
      what: 'Add the frontend package, which this command is part of',
      ok: Boolean(pkg?.dependencies?.['tauri-plugin-wasm-backend-api'] ?? pkg?.devDependencies?.['tauri-plugin-wasm-backend-api']),
      how: `${manager} add github:AJayClauGermany/tauri-plugin-wasm-backend`
    },
    permission(project, confText),
    {
      what: 'Keep wasm/dist in git, without the builds: the Rust build fails if a directory to bundle is missing',
      ok: ['.gitignore', '.gitkeep'].some((f) => existsSync(join(project.distDir, f))),
      how: 'Run `wasm-backend check --fix`',
      fixed: 'keeps the directory in git, without the builds in it',
      fix() {
        const file = join(project.distDir, '.gitignore')
        writeFile(file, '*\n!.gitignore\n')
        const ignore = join(project.wasmDir, '.gitignore')
        // The app's own .gitignore usually has `dist`.
        if (!existsSync(ignore)) writeFile(ignore, '!dist/\ntarget/\n# Written by `wasm-backend`.\n*/wit/deps/tauri-backend/\n')
        return file
      }
    },
    {
      what: 'Bundle the built modules with the app (src-tauri/tauri.conf.json)',
      ok: confText.includes('wasm/dist'),
      how: `"bundle": { "resources": ${JSON.stringify(RESOURCES)} }`,
      fixed: 'bundles wasm/dist with the app',
      // The list form of `resources` can't rename the directory.
      fix: conf && !Array.isArray(conf.bundle?.resources) && editConf((c) => {
        c.bundle = { ...c.bundle, resources: { ...c.bundle?.resources, ...RESOURCES } }
      })
    },
    ...['Dev', 'Build'].map((when) => command(when)),
    ...modules.map(({ name }) => ({
      what: `Tell the app about the module \`${name}\` (src-tauri/tauri.conf.json)`,
      ok: plugin.modules?.[name] !== undefined || rust.includes(`"${name}"`) || (!conf && confText.includes(name)),
      how: `"plugins": { "wasm-backend": { "modules": { "${name}": ${JSON.stringify(moduleConfig(name))} } } }`,
      fixed: `added the module \`${name}\`, which may emit ${name}://* events and nothing else`,
      fix: conf && editConf((c) => {
        const p = ((c.plugins ??= {})['wasm-backend'] ??= {})
        ;(p.modules ??= {})[name] = moduleConfig(name)
      })
    })),
    ...Object.entries(plugin.modules ?? {})
      .filter(([, config]) => !config.path && !config.devPath)
      .map(([name]) => ({
        what: `Find out what the configured module \`${name}\` is: there is no wasm/${name}`,
        ok: modules.some((m) => m.name === name),
        how: `Create it with \`wasm-backend new ${name}\`, correct the name, or give it a "path"`
      })),
    {
      what: 'Install the compiler for JavaScript modules',
      ok: !modules.some((m) => m.language === 'js') || findComponentizer(project) !== null,
      how: pkg?.devDependencies?.['componentize-qjs'] ? `${manager} install` : `${manager} add -D componentize-qjs`,
      fixed: 'added componentize-qjs, which compiles JavaScript modules',
      fix: pkg && !pkg.devDependencies?.['componentize-qjs'] && editPkg((p) => {
        ;(p.devDependencies ??= {})['componentize-qjs'] = '^0.7.0'
      })
    },
    ...[...new Set(modules.filter((m) => m.language === 'rust').map(rustTarget))].map((target) => ({
      what: 'Install the target Rust modules are compiled for',
      ok: hasRustTarget(target, root),
      how: `rustup target add ${target}`
    })),
    {
      tip: true,
      what: 'Optimize dependencies in debug builds: modules then (re)load in well under a second instead of up to half a minute (the first build takes a few minutes longer)',
      ok: !cargo || /^\[profile\.dev\.package\.("\*"|(wasmtime-internal-)?cranelift)/m.test(cargo) || !existsSync(tauriDir),
      how: '# src-tauri/Cargo.toml\n[profile.dev.package."*"]\nopt-level = 2'
    },
    {
      tip: true,
      what: 'Have the app write typed bindings for its modules while you develop (src-tauri/tauri.conf.json)',
      ok: !existsSync(join(root, 'tsconfig.json')) || /typescriptOutDir|typescript_out_dir/.test(confText + rust),
      how: '"plugins": { "wasm-backend": { "typescriptOutDir": "../src/wasm" } }',
      fixed: 'writes typed bindings to src/wasm while you develop',
      fix: conf && editConf((c) => {
        ;((c.plugins ??= {})['wasm-backend'] ??= {}).typescriptOutDir = '../src/wasm'
      })
    }
  ]
  // Without a src-tauri (only a wasm directory), only building matters.
  return existsSync(tauriDir) ? list : list.filter((s) => s.what.startsWith('Install'))

  /** `beforeDevCommand` / `beforeBuildCommand`, usually through a package.json script. */
  function command(when) {
    const key = `before${when}Command`
    const cli = `wasm-backend ${when.toLowerCase()}`
    const configured = conf?.build?.[key]
    const before = typeof configured === 'string' ? configured : configured?.script
    const name = /^(?:npm|pnpm|yarn|bun)(?: run)? ([\w:.-]+)$/.exec(before ?? '')?.[1] ?? when.toLowerCase()
    const script = pkg?.scripts?.[name]
    const wrapped = !script ? cli : when === 'Dev' ? `${cli} ${JSON.stringify(script)}` : `${cli} && ${script}`
    return {
      what: when === 'Dev' ? 'Rebuild modules while the app runs' : 'Build modules before the app is bundled',
      ok: [before, ...Object.values(pkg?.scripts ?? {}), conf ? '' : confText].some((s) => s?.includes(cli)),
      how: `"${name}": ${JSON.stringify(wrapped)}   (a script in package.json, run by "${key}" in tauri.conf.json)`,
      fixed: `\`${name}\` now runs \`${wrapped}\``,
      fix: conf && pkg && (!before || script) && (() => {
        if (!before) editConf((c) => ((c.build ??= {})[key] = `${manager} run ${name}`))()
        return editPkg((p) => ((p.scripts ??= {})[name] = wrapped))()
      })
    }
  }
}

function permission(project, confText) {
  const dir = join(project.tauriDir, 'capabilities')
  const files = existsSync(dir) ? readdirSync(dir).map((f) => join(dir, f)) : []
  const granted = [confText, ...files.map(readText)].some((t) => /wasm-backend:(default|allow-invoke)/.test(t))
  const json = files.filter((f) => f.endsWith('.json') && Array.isArray(readJson(f)?.permissions))
  const target = json.find((f) => f.endsWith('default.json')) ?? (json.length === 1 ? json[0] : undefined)
  return {
    what: 'Let the frontend call modules (src-tauri/capabilities/*.json)',
    ok: granted,
    how: '"permissions": [..., "wasm-backend:default"]',
    fixed: 'the frontend may call modules (wasm-backend:default)',
    fix: target && (() => {
      const capability = readJson(target)
      capability.permissions.push('wasm-backend:default')
      writeJson(target, capability)
      return target
    })
  }
}

function moduleConfig(name) {
  return { capabilities: { events: { emit: [`${name}://*`] } } }
}

function sources(dir) {
  if (!existsSync(dir)) return ''
  return readdirSync(dir, { recursive: true })
    .filter((f) => f.endsWith('.rs'))
    .map((f) => readText(join(dir, f)))
    .join('\n')
}

function packageManager(root) {
  const lockfiles = { 'pnpm-lock.yaml': 'pnpm', 'yarn.lock': 'yarn', 'bun.lock': 'bun', 'bun.lockb': 'bun' }
  return Object.entries(lockfiles).find(([file]) => existsSync(join(root, file)))?.[1] ?? 'npm'
}
