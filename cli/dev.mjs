// `beforeDevCommand`: keeps the modules built while the dev server runs.

import { spawn, spawnSync } from 'node:child_process'
import { delimiter, join } from 'node:path'
import { buildAll, watchAll } from './build.mjs'
import { log } from './project.mjs'

export async function dev(project, commands) {
  // Before anything else, so that the app finds the modules when it starts.
  await buildAll(project)
  watchAll(project)
  log('watching wasm/ for changes')
  if (commands.length === 0) return

  const env = { ...process.env }
  const path = Object.keys(env).find((k) => k.toUpperCase() === 'PATH') ?? 'PATH'
  env[path] = [join(project.root, 'node_modules', '.bin'), env[path]].filter(Boolean).join(delimiter)

  const children = commands.map((command, i) => {
    const child = spawn(command, { shell: true, cwd: project.root, env, stdio: [i === 0 ? 'inherit' : 'ignore', 1, 1] })
    child.on('exit', (code) => {
      // The first command is the dev server: without it there's nothing to do.
      if (i === 0) {
        children.forEach((c) => stop(c.pid))
        process.exit(code ?? 0)
      }
      log(`\`${command}\` exited with ${code}`)
    })
    return child
  })
  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
    process.on(signal, () => {
      children.forEach((c) => stop(c.pid, signal))
      process.exit()
    })
  }
}

/**
 * Stop a command and everything it started. Killing only the shell it runs in
 * can leave the dev server behind, which then blocks its port.
 */
function stop(pid, signal = 'SIGTERM') {
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/pid', String(pid), '/T', '/F'])
    return
  }
  const processes = (spawnSync('ps', ['-A', '-o', 'pid=,ppid='], { encoding: 'utf8' }).stdout ?? '')
    .split('\n')
    .map((line) => line.trim().split(/\s+/).map(Number))
  const tree = [pid]
  // Grows while it is walked.
  for (const parent of tree) tree.push(...processes.filter(([, ppid]) => ppid === parent).map(([child]) => child))
  for (const p of tree) {
    try {
      process.kill(p, signal)
    } catch {
      // Already gone.
    }
  }
}
