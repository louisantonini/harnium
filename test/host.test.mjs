import { hello, hostFolder } from './paths.mjs'
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { connect } from 'node:net'
import { createInterface } from 'node:readline'
import { join } from 'node:path'
import { mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from 'node:fs'
import { setTimeout as sleep } from 'node:timers/promises'

test('only the host answers split cursor queries with zero, one or two viewers', { timeout: 8000 }, async t => {
  const home = mkdtempSync('/tmp/harnium-query-')
  const shell = join(home, 'query')
  writeFileSync(shell, `#!/usr/bin/env node
const fs = require('node:fs')
process.stdin.setRawMode(true)
let input = ''
process.stdin.on('data', chunk => { input += chunk })
process.stdout.write('ready')
let n = 0
setInterval(() => {
  if (!fs.existsSync('ask-' + n)) return
  const i = n++
  process.stdout.write('\\x1b[3;7H\\x1b[')
  setTimeout(() => process.stdout.write('6n'), 25)
  setTimeout(() => {
    fs.writeFileSync('answer-' + i, input)
    input = ''
  }, 200)
}, 10)
`, { mode: 0o700 })
  const host = spawn('host/target/debug/harnium-host', [], {
    env: { ...process.env, HOME: home }, stdio: ['ignore', 'pipe', 'inherit']
  })
  const clients = []
  t.after(async () => {
    for (const socket of clients) socket.destroy()
    if (host.kill()) await once(host, 'exit')
    rmSync(home, { recursive: true, force: true })
  })
  await once(host.stdout, 'data')
  const path = readFileSync(join(hostFolder(home), 'desktop'), 'utf8').trim()
  let output = ''
  async function attach(message) {
    const socket = connect(path)
    socket.write(hello)
    clients.push(socket)
    const lines = createInterface({ input: socket })
    const selected = new Promise((resolve, reject) => {
      lines.on('line', line => {
        const m = JSON.parse(line)
        if (m.error) reject(Error(m.error))
        output += m.snapshot ?? m.data ?? ''
        if (m.selected) resolve(m.selected)
      })
    })
    socket.write(JSON.stringify(message) + '\n')
    return selected
  }
  const id = await attach({ op: 'new', kind: 'zsh', cwd: home, shell })
  while (!output.includes('ready')) await sleep(10)
  clients[0].destroy()
  await once(clients[0], 'close')
  for (let i = 0; i <= 2; i++) {
    if (i) await attach({ op: 'attach', id })
    writeFileSync(join(home, 'ask-' + i), '')
    const file = join(home, 'answer-' + i)
    for (let j = 0; j < 100 && !existsSync(file); j++) await sleep(10)
    assert.equal(readFileSync(file, 'utf8'), '\x1b[3;7R')
    assert.ok(!output.includes('\x1b[6n'))
  }
})
