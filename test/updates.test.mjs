import { test } from 'node:test'
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { join } from 'node:path'
import { readFileSync, statSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { hostFolder } from './paths.mjs'

function setup(t) {
  const home = realpathSync(mkdtempSync('/tmp/harnium-updates-'))
  mkdirSync(hostFolder(home), { recursive: true, mode: 0o700 })
  t.after(() => rmSync(home, { recursive: true, force: true }))
  const bin = process.platform === 'darwin'
    ? join(hostFolder(home), 'bin') : join(home, '.local/lib/harnium')
  const run = (...args) => {
    const result = spawnSync('host/target/debug/harnium-host', args,
      { encoding: 'utf8', env: { HOME: home, PATH: '/usr/bin:/bin' }, timeout: 5000 })
    assert.ifError(result.error)
    return result
  }
  const ok = (...args) => {
    const result = run(...args)
    assert.equal(result.status, 0, result.stderr)
    return result.stdout
  }
  const release = (version, protocol = 2, ctl = version, dir = join(home, version)) => {
    mkdirSync(dir, { recursive: true })
    for (const [file, build] of [['harnium-host', 'harnium ' + version], ['harnctl', 'harnctl ' + ctl]]) {
      writeFileSync(join(dir, file), `#!/bin/sh
case "$1" in
--version) echo '${build}';;
--protocol-version) echo '${protocol}';;
*) exit 1;;
esac
`, { mode: 0o700 })
    }
    return dir
  }
  const links = join(home, '.local/bin')
  mkdirSync(links, { recursive: true })
  for (const name of ['harnium-host', 'harnium']) symlinkSync(join(bin, 'harnium-host'), join(links, name))
  return { home, bin, run, ok, release }
}

test('flat installation update keeps both executables in place until explicit activation', t => {
  const { bin, run, ok, release } = setup(t)
  release('old', 2, 'old', bin)
  const versions = () => ['harnium-host', 'harnctl'].map(file =>
    spawnSync(join(bin, file), ['--version'], { encoding: 'utf8' }).stdout.trim())
  const before = versions()
  ok('update', release('candidate'))
  assert.match(ok('status'), /Staged +candidate/)
  assert.match(run('update', release('mixed', 2, 'different')).stderr, /must match/)
  assert.match(run('update', release('future', 3)).stderr, /different Harnium protocol/)
  assert.match(ok('status'), /Staged +candidate/)
  assert.deepEqual(versions(), before)
  const { staged } = JSON.parse(ok('status', '--json'))
  assert.equal(staged.version, 'candidate')
  assert.match(run('update', '--activate', 'stale').stderr, /selection changed/)
  assert.deepEqual(versions(), before)
  ok('update', '--activate', staged.id)
  assert.deepEqual(versions(), ['harnium candidate', 'harnctl candidate'])
  assert.match(ok('status'), /Previous +old/)
  assert.doesNotMatch(ok('status'), /Staged/)
  assert.match(run('update', '--activate').stderr, /no staged release/)
  const active = realpathSync(join(bin, 'harnium-host'))
  ok('update', release('next'))
  ok('rollback')
  assert.deepEqual(versions(), before)
  assert.match(ok('status'), /Staged +next/)
  ok('rollback')
  assert.equal(realpathSync(join(bin, 'harnium-host')), active)
  assert.match(ok('status'), /stopped/)
})

test('inactive Operator survives rollback and subsequent upgrade', t => {
  const { home, bin, ok, release } = setup(t)
  release('previous', 2, 'previous', bin)
  const current = join(hostFolder(home), 'operator-4787.json')
  const save = (path, n) => {
    const data = JSON.stringify({ kind: 'codex', cwd: home, model: 'model-' + n, effort: 'medium',
      resume: '00000000-0000-4000-8000-00000000000' + n })
    writeFileSync(path, data, { mode: 0o600 })
    return data
  }
  const check = (path, data) => {
    assert.equal(readFileSync(path, 'utf8'), data)
    assert.equal(statSync(path).mode & 0o777, 0o600)
  }
  const initial = save(current, 1)
  ok('update', release('candidate'))
  ok('update', '--activate')
  check(current, initial)
  const changed = save(current, 2)
  ok('rollback')
  check(current, changed)
  const latest = save(current, 3)
  ok('rollback')
  check(current, latest)
})

test('rollback rejects a release with a different protocol before switching', t => {
  const { bin, ok, run, release } = setup(t)
  release('previous', 1, 'previous', bin)
  const instructions = ok('update', release('candidate'))
  assert.match(instructions, /harnium stop/)
  assert.match(instructions, /staged\/harnium-host' update --activate/)
  ok('update', '--activate')
  assert.match(run('rollback').stderr, /different Harnium protocol/)
  assert.match(ok('status'), /Selected +candidate/)
})
