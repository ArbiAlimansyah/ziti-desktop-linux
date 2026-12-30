import assert from 'node:assert/strict'
import { test } from 'node:test'
import { connectionKind, describeConnection } from '../app/connection.mjs'

const io = text => `tunnel socket not reachable: ${text}`
const NO_ANSWER = 'the tunnel does not answer'

test('connection errors of the backend map to a kind', () => {
  assert.equal(connectionKind(io('No such file or directory (os error 2)')), 'stopped')
  assert.equal(connectionKind(io('Connection refused (os error 111)')), 'stopped')
  assert.equal(connectionKind(io('Permission denied (os error 13)')), 'denied')
  assert.equal(connectionKind(NO_ANSWER), 'timeout')
  assert.equal(connectionKind('the tunnel did not answer in time, it may still work on the command'), 'timeout')
  assert.equal(connectionKind(io('Broken pipe (os error 32)')), 'other')
  assert.equal(connectionKind('tunnel socket not trusted: /tmp/x is owned by uid 1001, expected one of [0]'), 'untrusted')
  assert.equal(connectionKind('unexpected reply from tunnel: no JSON'), 'other')
  assert.equal(connectionKind('tunnel rejected the command: timed out'), 'other')
})

test('every kind has its own title and names whom to ask', () => {
  const errors = [io('x (os error 2)'), io('x (os error 13)'), NO_ANSWER, 'tunnel socket not trusted: x', 'x']
  const texts = errors.map(describeConnection)
  assert.equal(new Set(texts.map(t => t.title)).size, errors.length)
  for (const { body } of texts)
    assert.match(body, /ask your IT support/)
})

test('an untrusted service gives no advice to restart', () => {
  assert.doesNotMatch(describeConnection('tunnel socket not trusted: x').body, /restart/i)
})
