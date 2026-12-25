#!/usr/bin/env node
// `wasm-backend`: creates, builds and watches the backend modules in ./wasm.
// Plain Node, no build step: what runs is what you read here.

import { build, buildAll } from './build.mjs'
import { check } from './check.mjs'
import { create } from './create.mjs'
import { dev } from './dev.mjs'
import { UserError, findProject, log } from './project.mjs'

const HELP = `wasm-backend: backend modules for tauri-plugin-wasm-backend

Usage:
  wasm-backend new <name> [--rust]   create wasm/<name> (JavaScript, or Rust) and
                                     wire it into the Tauri app
  wasm-backend dev ["command" ...]   build the modules, rebuild them on change, and
                                     run the commands (the dev server) next to it
  wasm-backend build [name ...]      build modules into wasm/dist
  wasm-backend check [--fix]         say what is missing for the modules to work,
                                     and do what can be done automatically

A module is a directory in wasm/ with an index.js or a Cargo.toml.
Docs: https://github.com/AJayClauGermany/tauri-plugin-wasm-backend`

/** The option each command takes. */
const FLAGS = { new: '--rust', check: '--fix' }

async function main([command, ...args]) {
  const flag = args.find((a) => a.startsWith('-'))
  if (!command || ['help', '--help', '-h'].includes(command) || ['--help', '-h'].includes(flag)) {
    console.log(HELP)
    return 0
  }
  if (flag && FLAGS[command] !== flag) throw new UserError(`unknown option ${flag}\n\n${HELP}`)

  switch (command) {
    case 'new': {
      const names = args.filter((a) => a !== '--rust')
      if (names.length !== 1) throw new UserError('usage: wasm-backend new <name> [--rust]')
      return create(findProject(), names[0], args.includes('--rust') ? 'rust' : 'js')
    }
    case 'dev':
      return dev(findProject(), args)
    case 'build': {
      const project = findProject()
      if (args.length === 0) return (await buildAll(project)) ? 0 : 1
      const built = await Promise.all(args.map((name) => build(project, project.module(name))))
      return built.every(Boolean) ? 0 : 1
    }
    case 'check':
      return check(findProject(), { fix: args.includes('--fix') })
    default:
      throw new UserError(`unknown command \`${command}\`\n\n${HELP}`)
  }
}

main(process.argv.slice(2)).then(
  // `undefined` keeps running (dev).
  (code) => code !== undefined && process.exit(code),
  (error) => {
    log(error instanceof UserError ? `error: ${error.message}` : error.stack)
    process.exit(1)
  }
)
