import { hello, hostFolder } from './paths.mjs'
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { connect } from 'node:net'
import { createInterface } from 'node:readline'
import { join } from 'node:path'
import { mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs'

test('SSH command joins the private desktop workspace after restart', { timeout: 10000 }, async t => {
  const home = mkdtempSync('/tmp/harnium-native-')
  const folder = hostFolder(home)
  const start = args => spawn('host/target/debug/harnium-host', args,
    { env: { ...process.env, HOME: home }, stdio: ['pipe', 'pipe', 'inherit'] })
  t.after(() => rmSync(home, { recursive: true, force: true }))
  let layout = []
  for (let run = 0; run < 2; run++) {
    const host = start([])
    t.after(() => host.kill())
    const [ready] = await once(host.stdout, 'data')
    assert.match(String(ready), /desktop ready/)
    const path = readFileSync(join(folder, 'desktop'), 'utf8').trim()
    assert.equal(statSync(path).mode & 0o777, 0o600)
    for (const request of [{op:'observe'}, {op:'hello',protocolVersion:1}, {op:'layout',action:'group',name:'Rejected',parent:''}]) {
      const bad = connect(path)
      const replies = createInterface({ input: bad })[Symbol.asyncIterator]()
      bad.write(JSON.stringify(request) + '\n')
      const rejection = JSON.parse((await replies.next()).value)
      assert.match(rejection.error, /Incompatible/)
      assert.equal(rejection.protocolVersion, 2)
      assert.equal(rejection.tabs, undefined)
      assert.equal((await replies.next()).done, true)
    }
    const mac = connect(path)
    mac.write(hello)
    const messages = createInterface({ input: mac })[Symbol.asyncIterator]()
    assert.deepEqual(JSON.parse((await messages.next()).value).layout, layout)
    const phone = start(['connect'])
    t.after(() => phone.kill())
    phone.stdin.write(hello)
    const lines = createInterface({input: phone.stdout})[Symbol.asyncIterator]()
    assert.deepEqual(JSON.parse((await lines.next()).value).layout, layout)
    phone.stdin.write('{"op":"operatorCommand","action":"list"}\n')
    assert.match(JSON.parse((await lines.next()).value).error, /Local access required/)
    phone.stdin.write('{"op":"layout","action":"group","name":"Shared","parent":""}\n')
    assert.deepEqual(JSON.parse((await messages.next()).value).layout, layout)
    const updated = JSON.parse((await messages.next()).value).layout
    assert.deepEqual(updated.slice(0, -1), layout)
    assert.equal(updated.at(-1).name, 'Shared')
    layout = updated
    mac.destroy()
    const exited = Promise.all([once(host, 'exit'), once(phone, 'exit')])
    host.kill()
    await exited
  }
})
