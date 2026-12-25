// Every function `wit/world.wit` exports is a command of this module.
//
// Edit this file while the app runs: the module is rebuilt and swapped in,
// without recompiling or restarting the app.

import { emit } from 'tauri:backend/host@0.1.0'

export function greet(name) {
  // Goes to the app's log.
  console.log('greeting', name)
  // Allowed by `events.emit` in the module's capabilities.
  emit('{{name}}://greeted', JSON.stringify({ name }))
  return `Hello, ${name}, from WebAssembly!`
}

// `result<f64, string>`: what is thrown here rejects the frontend's promise.
export function divide(a, b) {
  if (b === 0) throw 'division by zero'
  return a / b
}
