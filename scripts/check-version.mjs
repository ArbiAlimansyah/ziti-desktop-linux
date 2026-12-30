// Fail unless all version fields are the same, and match the tag if one is given.
// Usage: node scripts/check-version.mjs [v1.2.3]
import { readFileSync } from 'node:fs'
import process from 'node:process'

const read = path => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8')

const versions = {
  'package.json': JSON.parse(read('package.json')).version,
  'src-tauri/tauri.conf.json': JSON.parse(read('src-tauri/tauri.conf.json')).version,
  'src-tauri/Cargo.toml': read('src-tauri/Cargo.toml').match(/^\[package\]\nname = "ziti-desktop"\nversion = "(.+)"$/m)?.[1],
  'src-tauri/Cargo.lock': read('src-tauri/Cargo.lock').match(/^name = "ziti-desktop"\nversion = "(.+)"$/m)?.[1],
}

const tag = process.argv[2]
const expected = tag ? tag.replace(/^v/, '') : versions['package.json']
const wrong = Object.entries(versions).filter(([, version]) => version !== expected)
for (const [path, version] of wrong)
  console.error(`${path} has version ${version}, expected ${expected}`)
process.exitCode = wrong.length ? 1 : 0
