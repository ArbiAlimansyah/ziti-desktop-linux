import assert from 'node:assert/strict'
import { before, beforeEach, mock, test } from 'node:test'
import { describeSignIn, SIGN_IN_LIMIT_MS, signInDone } from '../app/signin.mjs'

const A = { identifier: '/ids/a.json', name: 'a', health: 'ext_login_expired', everSignedIn: false, active: true, extAuthProviders: ['idp'], services: [] }
const open = { identifier: A.identifier, name: 'a', enroll: false, late: false, request: null }

test('a sign-in is done once its identity waits for no login', () => {
  assert.equal(signInDone(open, []), false)
  assert.equal(signInDone(open, [A]), false)
  assert.equal(signInDone(open, [{ ...A, identifier: '/ids/b.json', health: 'ok' }]), false)
  assert.equal(signInDone(open, [{ ...A, health: 'mfa_needed' }]), true)
  assert.equal(signInDone(open, [{ ...A, health: 'no_services' }]), true)
})

test('an open sign-in names the limit', () => {
  assert.match(describeSignIn(open, []).title, /within one minute/)
  assert.equal(describeSignIn(open, [A]).hint, null)
})

test('a failed sign-in hints at the other kind of account', () => {
  const late = { ...open, late: true }
  assert.equal(describeSignIn(late, [A]).title, 'The sign-in took too long')
  assert.match(describeSignIn(late, [A]).hint, /Remove a .*"First time here" or "New account"/)
  assert.match(describeSignIn(late, []).hint, /Use "First time here" or "New account"/)
  assert.equal(describeSignIn(late, [{ ...A, everSignedIn: true }]).hint, null)
  assert.match(describeSignIn({ ...late, enroll: true }, []).hint, /"Already registered"/)
})

// The shared state of the window with a backend that only this test plays.
const calls = []
let identities = []
let refuse = null
globalThis.window = {
  __TAURI_INTERNALS__: {
    async invoke(command, args) {
      calls.push([command, args])
      if (refuse && command !== 'tunnel_status')
        throw refuse
      if (command === 'tunnel_status')
        return { identities }
      return command === 'add_identity_url' ? A.identifier : undefined
    },
  },
}
globalThis.localStorage = { getItem: () => null, setItem: () => {} }
// Outside a component Vue warns about the mount hooks; nothing mounts here.
mock.method(console, 'warn', () => {})
let signIn, registered, status, actionError, addByUrl, retrySignIn, dismissSignIn, login, refresh, remove
before(async () => {
  // Loaded late, because the module needs the globals above.
  const { useTunnelStatus } = await import('../app/composables/useTunnelStatus.ts')
  ;({ signIn, registered, status, actionError, addByUrl, retrySignIn, dismissSignIn, login, refresh, remove } = useTunnelStatus())
})

const request = { name: 'a', url: 'https://controller.example.com', provider: 'idp', enroll: true }
const settle = () => new Promise(resolve => setImmediate(resolve))

beforeEach(async () => {
  dismissSignIn()
  registered.value.clear()
  identities = []
  refuse = null
  await refresh()
  calls.length = 0
})

test('a registration without its identity after the limit offers a new try', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  await addByUrl(request)
  assert.equal(signIn.value.late, false)
  t.mock.timers.tick(SIGN_IN_LIMIT_MS - 1)
  await settle()
  assert.equal(signIn.value.late, false)
  t.mock.timers.tick(1)
  await settle()
  assert.equal(signIn.value.late, true)
  calls.length = 0
  await retrySignIn()
  assert.deepEqual(calls[0], ['add_identity_url', request])
  assert.equal(signIn.value.late, false)
})

test('the notice goes away when the identity is signed in, also after the limit', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  await addByUrl(request)
  t.mock.timers.tick(SIGN_IN_LIMIT_MS)
  await settle()
  identities = [{ ...A, health: 'ok' }]
  await refresh()
  assert.equal(signIn.value, null)
})

test('a new account is asked for its second sign-in and not told that it took too long', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  await addByUrl(request)
  // Listed, but the daemon has not asked for the login yet.
  identities = [{ ...A, health: 'no_services' }]
  await refresh()
  assert.equal(signIn.value.registered, false)
  identities = [A]
  await refresh()
  assert.equal(signIn.value.registered, true)
  assert.equal(describeSignIn(signIn.value, identities).title, 'Your account is registered')
  assert.ok(registered.value.has(A.identifier))
  t.mock.timers.tick(SIGN_IN_LIMIT_MS)
  await settle()
  assert.equal(signIn.value.late, false)

  calls.length = 0
  await retrySignIn()
  assert.equal(calls[0][0], 'external_login')
  assert.equal(signIn.value.registered, false)
  t.mock.timers.tick(SIGN_IN_LIMIT_MS)
  await settle()
  // A late second sign-in must not send the user back to the registration.
  assert.equal(signIn.value.late, true)
  assert.equal(describeSignIn(signIn.value, identities).hint, null)
  identities = [{ ...A, health: 'ok' }]
  await refresh()
  assert.equal(signIn.value, null)
})

test('a new account without services is not reported as failed', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  await addByUrl(request)
  identities = [{ ...A, health: 'no_services' }]
  t.mock.timers.tick(SIGN_IN_LIMIT_MS)
  await settle()
  assert.equal(signIn.value, null)
})

test('a listed identity starts over with its login button', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  await addByUrl({ ...request, enroll: false })
  identities = [A]
  t.mock.timers.tick(SIGN_IN_LIMIT_MS)
  await settle()
  assert.equal(signIn.value.late, true)
  calls.length = 0
  await retrySignIn()
  assert.deepEqual(calls[0], ['external_login', { identifier: A.identifier, provider: 'idp' }])
  assert.equal(signIn.value.late, false)
})

test('a refresh of a running login shows no notice', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  identities = [A]
  await refresh()
  await login({ ...A, health: 'ok', auth: { state: 'authenticated', needs: null }, loginEndExact: true })
  assert.ok(calls.some(([command]) => command === 'external_login'))
  assert.equal(signIn.value, null)
})

test('a refused start shows no open sign-in, and a removed identity ends it', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  refuse = 'a sign-in is still open'
  await assert.rejects(addByUrl(request), /still open/)
  assert.equal(signIn.value, null)
  refuse = null
  identities = [A]
  await addByUrl({ ...request, enroll: false })
  await settle()
  assert.equal(status.value.identities.length, 1)
  await remove(A)
  assert.equal(signIn.value, null)
  assert.equal(actionError.value, null)
})
