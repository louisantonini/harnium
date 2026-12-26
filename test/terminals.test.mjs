import { hello } from './paths.mjs'
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { createInterface } from 'node:readline'
import { spawn } from 'node:child_process'
import { EventEmitter } from 'node:events'

test(
  'SSH session switch, resize, reconnect and close preserve identity and scrollback',
  { timeout: 12000 },
  async (t) => {
    const cwd = mkdtempSync('/tmp/harnium-ssh-test-')
    const start = args => spawn('host/target/debug/harnium-host', args,
      { env: { ...process.env, HOME: cwd }, stdio: ['pipe','pipe','inherit'] })
    const host = start([])
    t.after(async () => {
      if (host.kill()) await once(host, 'exit')
      rmSync(cwd, { recursive: true, force: true })
    })
    await once(host.stdout, 'data')
    function openSocket() {
      const child = start(['connect'])
      child.stdin.write(hello)
      const socket = new EventEmitter()
      socket.send = msg => child.stdin.write(msg + '\n')
      socket.close = () => child.stdin.end()
      child.once('spawn', () => socket.emit('open'))
      child.once('close', () => socket.emit('close'))
      createInterface({input:child.stdout}).on('line', line => socket.emit('message', line))
      return socket
    }
    let client, queue, next
    const send = (message) => client.send(JSON.stringify(message))
    const read = async (match) => {
      for (;;) {
        const m = queue.length
          ? queue.shift()
          : await new Promise((resolve) => {
              next = resolve
            })
        if (match(m)) return m
        assert.equal(m.error, undefined)
      }
    }
    async function connect() {
      queue = []
      next = null
      client = openSocket()
      client.on('message', (buf) => {
        const m = JSON.parse(buf)
        if (next) {
          const resolve = next
          next = null
          resolve(m)
        } else queue.push(m)
      })
      return (await read((m) => m.tabs)).tabs
    }
    assert.deepEqual(await connect(), [])
    send({op:'operatorCommand', action:'list'})
    assert.match((await read(m=>m.error)).error,/Local access required/)
    send({ op: 'new', kind: 'bad', cwd, request: 7 })
    assert.equal((await read((m) => m.error)).request, 7)
    const open = { op: 'new', kind: 'zsh', cwd }
    send(open)
    const id = (await read((m) => m.selected)).selected
    send({ op: 'size', id, cols: 53, rows: 30 })
    send({ op: 'input', id, data: 'for i in {1..100}; do echo row-$i; done\r' })
    let output = ''
    await read((m) => {
      output += m.data ?? ''
      return output.includes('row-100')
    })
    send(open)
    const other = (await read((m) => m.selected)).selected
    assert.notEqual(id, other)
    client.close()
    await once(client, 'close')
    assert.deepEqual(
      (await connect()).map((t) => [t.id, t.number]),
      [
        [id, 1],
        [other, 2],
      ],
    )
    send({ op: 'attach', id })
    const result = await read((m) => m.selected)
    assert.equal(result.selected, id)
    assert.equal(result.cols, 53)
    assert.match(result.snapshot, /row-10\b/)
    assert.match(result.snapshot, /row-100/)
    // Focus changes ownership even without a geometry change. Background
    // layout updates only affect the fallback when the owner leaves.
    const mac = openSocket()
    await once(mac, 'open')
    function macAttach(target) {
      return new Promise(resolve => {
        function receive(raw) {
          if (JSON.parse(raw).selected !== target) return
          mac.off('message', receive)
          resolve()
        }
        mac.on('message', receive)
        mac.send(JSON.stringify({ op: 'attach', id: target }))
      })
    }
    async function sizeIs(cols, rows) {
      send({ op: 'attach', id })
      const shot = await read(m => m.selected === id)
      assert.deepEqual([shot.cols, shot.rows], [cols, rows])
    }
    await macAttach(id)
    const wide = JSON.stringify({ op: 'size', id, focus: true, cols: 120, rows: 44 })
    mac.send(wide)
    await macAttach(id)
    await sizeIs(120, 44)
    const phone = { op: 'size', id, focus: true, cols: 47, rows: 36 }
    send(phone)
    await sizeIs(47, 36)
    mac.send(JSON.stringify({ op: 'size', id, focus: false, cols: 110, rows: 40 }))
    await macAttach(id)
    await sizeIs(47, 36)
    send({ op: 'releaseSize', id })
    send({ ...phone, focus: false })
    await sizeIs(110, 40)
    send(phone)
    await sizeIs(47, 36)
    mac.send(wide)
    await macAttach(id)
    send({ ...phone, focus: false, rows: 18 })
    await sizeIs(120, 44)
    await macAttach(other)
    await sizeIs(47, 18)
    await macAttach(id)
    mac.send(wide)
    await macAttach(id)
    await sizeIs(120, 44)
    mac.close()
    await once(mac, 'close')
    await sizeIs(47, 18)
    send({ op: 'close', id })
    assert.deepEqual(
      (await read((m) => m.tabs)).tabs.map((t) => t.id),
      [other],
    )
    send({ op: 'close', id: other })
    assert.deepEqual((await read((m) => m.tabs)).tabs, [])
  },
)
