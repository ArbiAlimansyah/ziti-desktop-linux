import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { describeDns, dnsNeedsAttention, dnsSummary } from '../app/dns.mjs'
import { describeHealth } from '../app/health.mjs'

/** States that the Rust view models can send to the window. */
const HEALTH_STATES = ['ok', 'disabled', 'ext_login_expired', 'mfa_needed', 'no_services', 'unreachable']
const DNS_STATES = ['unsupported', 'idle', 'ok', 'bypassed', 'contested', 'not_routed', 'failed']

/** Return the variants of a Rust enum in the form that serde sends. */
async function variants(file, name) {
  const source = await readFile(new URL(`../src-tauri/src/${file}`, import.meta.url), 'utf8')
  const body = source.split(`pub enum ${name} {`)[1]?.split('\n}')[0] ?? ''
  return [...body.matchAll(/^ {4}([A-Z]\w*)/gm)]
    .map(m => m[1].replace(/(?!^)[A-Z]/g, c => `_${c}`).toLowerCase())
}

function dnsCheck(state) {
  return {
    state,
    tunnelInterface: 'ziti0',
    bypassed: [],
    contestedBy: 'tun0',
    notRouted: [],
    notRoutedCount: 0,
    checked: [],
    helperRunning: true,
    error: null,
  }
}

test('every health state has its own text', () => {
  const labels = HEALTH_STATES.map(s => describeHealth(s).label)
  assert.equal(new Set(labels).size, HEALTH_STATES.length)
  for (const label of labels)
    assert.doesNotMatch(label, /unknown/i)
})

test('every DNS state has its own text, and every warning its own title', () => {
  const checks = DNS_STATES.map(dnsCheck)
  assert.equal(new Set(checks.map(dnsSummary)).size, DNS_STATES.length)
  const warnings = checks.filter(dnsNeedsAttention)
  assert.equal(new Set(warnings.map(c => describeDns(c).title)).size, warnings.length)
})

test('the window knows every state of the Rust enums', async () => {
  const health = await variants('ipc/health.rs', 'Health')
  const dns = await variants('dns/check.rs', 'DnsState')
  assert.ok(health.includes('ext_login_expired') && dns.includes('not_routed'), 'the enums were not found')
  assert.deepEqual(health.filter(s => !HEALTH_STATES.includes(s)), [])
  assert.deepEqual(dns.filter(s => !DNS_STATES.includes(s)), [])
})
