import assert from 'node:assert/strict'
import { test } from 'node:test'
import { describeDns, dnsAlertStep, dnsNeedsAttention, dnsReport, dnsSummary, servicesKey } from '../app/dns.mjs'

const base = {
  state: 'ok',
  tunnelInterface: 'ziti0',
  bypassed: [],
  contestedBy: null,
  notRouted: [],
  notRoutedCount: 0,
  checked: ['app.corp.test'],
  helperRunning: true,
}
const leak = { ...base, state: 'bypassed', bypassed: [{ name: 'app.corp.test', address: '64:ff9b::cb00:710a', interface: 'wlan0' }] }

test('only real problems need attention', () => {
  for (const state of ['ok', 'idle', 'unsupported'])
    assert.equal(dnsNeedsAttention({ ...base, state }), false)
  for (const state of ['bypassed', 'contested', 'not_routed', 'failed'])
    assert.equal(dnsNeedsAttention({ ...base, state }), true)
  assert.equal(dnsNeedsAttention(null), false)
  assert.equal(describeDns(base), null)
})

test('a bypass names the address and the interface', () => {
  const text = describeDns(leak)
  assert.equal(text.title, 'Some addresses bypass the Tunnel')
  assert.deepEqual(text.names, ['app.corp.test → 64:ff9b::cb00:710a (wlan0)'])
  assert.doesNotMatch(text.body, /administrator/)
})

test('a stopped or missing helper is named', () => {
  assert.match(describeDns({ ...leak, helperRunning: false }).body, /does not run\. Ask your administrator/)
  assert.match(describeDns({ ...leak, helperRunning: null }).body, /\.deb package/)
})

test('names without a route are listed with the rest counted', () => {
  const text = describeDns({ ...base, state: 'not_routed', notRouted: ['a.test', 'b.test'], notRoutedCount: 7 })
  assert.deepEqual(text.names, ['a.test', 'b.test', 'and 5 more'])
})

test('another connection is named by its interface', () => {
  assert.match(describeDns({ ...base, state: 'contested', contestedBy: 'tun0' }).body, /interface tun0/)
})

test('the summary covers every state', () => {
  assert.equal(dnsSummary(null), 'DNS was not checked yet.')
  assert.equal(dnsSummary(base), 'DNS: all service names use the Tunnel.')
  assert.equal(dnsSummary(leak), 'DNS: some addresses bypass the Tunnel.')
  assert.equal(dnsSummary({ ...base, state: 'contested', contestedBy: 'tun0' }), 'DNS: another connection handles addresses of the Tunnel.')
})

test('the report holds the facts for the support', () => {
  const report = dnsReport({ ...leak, helperRunning: null }, 'v1.22.1', '2026-12-30T06:00:00.000Z')
  assert.match(report, /^Time: 2026-12-30T06:00:00\.000Z$/m)
  assert.match(report, /^Answers outside the Tunnel: app\.corp\.test = 64:ff9b::cb00:710a on wlan0$/m)
  assert.match(report, /^Helper service: not installed$/m)
  assert.match(report, /^Names without a route: 0$/m)
})

test('a failed check is not mistaken for a system without the check or a missing route', () => {
  const failed = { ...base, state: 'failed', error: 'timed out' }
  assert.equal(describeDns(failed).title, 'The DNS check did not work')
  assert.equal(describeDns({ ...base, state: 'something_new' }).title, 'The DNS check did not work')
  assert.equal(dnsSummary(failed), 'DNS: the check did not work (timed out).')
  assert.equal(dnsSummary({ ...failed, error: null }), 'DNS: the check did not work.')
  assert.match(dnsReport(failed, '', 'now'), /^Check error: timed out$/m)
  assert.doesNotMatch(dnsReport(base, '', 'now'), /Check error/)
})

test('a desktop notice needs two looks that agree', () => {
  assert.equal(dnsAlertStep('bypassed', 'ok', null), 'confirm')
  assert.equal(dnsAlertStep('bypassed', null, null), 'confirm')
  assert.equal(dnsAlertStep('bypassed', 'contested', null), 'alert')
  assert.equal(dnsAlertStep('contested', 'contested', null), 'alert')
  for (const state of ['ok', 'idle', 'unsupported', 'not_routed', 'failed', null])
    assert.equal(dnsAlertStep(state, 'bypassed', null), null)
})

test('one problem gives one desktop notice, a worse one a second', () => {
  assert.equal(dnsAlertStep('contested', 'contested', 'contested'), null)
  assert.equal(dnsAlertStep('contested', 'bypassed', 'bypassed'), null)
  assert.equal(dnsAlertStep('bypassed', 'contested', 'contested'), 'alert')
})

test('the services key changes with active services only', () => {
  const id = { identifier: 'a.json', active: true, services: [{ name: 's1' }] }
  const key = servicesKey([id])
  assert.notEqual(key, servicesKey([{ ...id, services: [{ name: 's1' }, { name: 's2' }] }]))
  assert.equal(servicesKey([{ ...id, active: false }]), '')
  assert.equal(key, servicesKey([id, { identifier: 'b.json', active: false, services: [] }]))
})
