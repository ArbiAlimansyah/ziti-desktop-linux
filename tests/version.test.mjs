import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import process from 'node:process'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

const script = fileURLToPath(new URL('../scripts/check-version.mjs', import.meta.url))
const check = (...args) => spawnSync(process.execPath, [script, ...args], { encoding: 'utf8' })
const { version } = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'))

test('all version fields are the same', () => {
  const run = check()
  assert.equal(run.status, 0, run.stderr)
})

test('a release tag must name the version of the package', () => {
  assert.equal(check(`v${version}`).status, 0)
  const run = check('v0.0.1')
  assert.equal(run.status, 1)
  for (const file of ['package.json', 'tauri.conf.json', 'Cargo.toml', 'Cargo.lock'])
    assert.match(run.stderr, new RegExp(`${file} has version ${version}, expected 0.0.1`))
})
