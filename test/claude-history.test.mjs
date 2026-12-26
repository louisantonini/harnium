import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { connect } from 'node:net'
import { createInterface } from 'node:readline'
import { join } from 'node:path'
import { mkdtempSync, mkdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { hello, hostFolder } from './paths.mjs'

test('Claude Resume uses local root conversations without Node or the SDK', { timeout: 15000 }, async t => {
  const home = realpathSync(mkdtempSync('/tmp/harnium-claude-'))
  const host = spawn('host/target/debug/harnium-host', [], {
    env: { HOME: home, PATH: '/usr/bin:/bin' }, stdio: ['ignore', 'pipe', 'inherit']
  })
  t.after(async () => {
    if (host.exitCode === null && !host.signalCode) {
      host.kill()
      await once(host, 'exit')
    }
    rmSync(home, { recursive: true, force: true })
  })
  await once(host.stdout, 'data')
  const socket = connect(readFileSync(join(hostFolder(home), 'desktop'), 'utf8').trim())
  const lines = createInterface({ input: socket })[Symbol.asyncIterator]()
  socket.write(hello)
  await lines.next()
  let seq = 0
  async function send(op, args = {}) {
    const token = String(++seq)
    socket.write(JSON.stringify({ kind: 'claude', op, token, ...args }) + '\n')
    for (;;) {
      const { discovery } = JSON.parse((await lines.next()).value)
      if (discovery?.token === token) return discovery
    }
  }
  assert.deepEqual((await send('discover')).rows, [])
  const projects = join(home, '.claude', 'projects')
  const dir = join(projects, home.replace(/[^a-zA-Z0-9]/g, '-'))
  mkdirSync(dir, { recursive: true })
  const id = '12345678-1234-1234-1234-123456789012'
  const msg = (type, content, extra) => JSON.stringify({
    type, cwd: home, sessionId: id, message: { role: type, content }, ...extra
  })
  const file = join(dir, id + '.jsonl')
  writeFileSync(file, [
    msg('user', 'hidden', { isMeta: true }),
    msg('user', 'question'),
    msg('assistant', 'hidden', { isSidechain: true }),
    msg('assistant', 'hidden', { sessionId: 'other' }),
    msg('assistant', [{ type: 'thinking', text: 'hidden' }, { type: 'text', text: 'answer' }]),
    msg('user', [{ type: 'tool_result', content: 'hidden' }]),
    JSON.stringify({ type: 'custom-title', sessionId: id, customTitle: 'Title' }),
    '{'
  ].join('\n'))
  symlinkSync(file, join(dir, id.replace(/^1/, '2') + '.jsonl'))
  const { rows } = await send('discover')
  assert.equal(rows.length, 1)
  assert.equal(rows[0].id, id)
  assert.equal(rows[0].title, 'Title')
  assert.equal(rows[0].sample, 'question')
  const target = { id, path: home, kind: 'claude' }
  const preview = await send('preview', target)
  assert.equal(preview.partial, true)
  assert.deepEqual(preview.lines, [{ user: false, text: 'answer' }, { user: true, text: 'question' }])
  assert.equal((await send('scan', { rows: [target], query: 'question' })).match, 'question')
  assert.equal((await send('preview', { ...target, path: '/' })).failed, true)
  for (let i = 0; i < 40; i++) {
    const sessionId = id.slice(0, -2) + (50 + i)
    writeFileSync(join(dir, sessionId + '.jsonl'), msg('user', 'another', { sessionId }))
  }
  const first = await send('discover')
  assert.equal(first.rows.length, 40)
  const second = await send('discover', { cursor: first.next })
  assert.equal(second.rows.length, 1)
  assert.equal(new Set([...first.rows, ...second.rows].map(row => row.id)).size, 41)
  rmSync(projects, { recursive: true })
  symlinkSync(home, projects)
  const failure = await send('discover')
  assert.equal(failure.failed, true)
  assert.equal(failure.retryable, false)
  socket.destroy()
})
