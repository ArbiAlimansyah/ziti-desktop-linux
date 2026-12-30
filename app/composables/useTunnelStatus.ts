import type { UnlistenFn } from '@tauri-apps/api/event'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { onBeforeUnmount, onMounted, ref, shallowRef } from 'vue'
import { loginAction, rememberProviders } from '../health.mjs'
import { registrationDone, SIGN_IN_LIMIT_MS, signInDone } from '../signin.mjs'

export interface AddressView { text: string, link: string | null }
export interface ServiceView {
  name: string
  protocols: string[]
  addresses: AddressView[]
  ports: string[]
  accessible: boolean | null
}
export interface IdentityView {
  name: string
  identifier: string
  active: boolean
  health: string
  services: ServiceView[]
  extAuthProviders: string[]
  auth: { state: string, needs: string | null } | null
  loginEndsAt: number | null
  loginEndExact: boolean
  everSignedIn: boolean
  mfa: MfaView
}
export interface MfaView {
  enabled: boolean
  needed: boolean
  /** A service of the identity has an MFA posture check. */
  postureRequired: boolean
  /** An MFA posture check of a service fails. */
  postureFailing: boolean
  /** Seconds until the first service needs a new code; null without an MFA posture timeout. */
  codeDueIn: number | null
}
/** TOTP enrollment data; carries the seed, so it lives only in the open dialog. */
export interface EnrollmentView {
  qrSvg: string
  secret: string
  recoveryCodes: string[]
}
export interface Overlap {
  pattern: string
  patternIdentity: string
  patternIdentifier: string
  coveredIdentity: string
  coveredIdentifier: string
  coveredNames: string[]
}
export interface DaemonInfo {
  version: string
  minimum: string
  supported: boolean
}
export interface StatusView {
  daemon: DaemonInfo
  identities: IdentityView[]
  overlaps: Overlap[]
  overlapCheckIncomplete: string[]
}

/** Form of "Add by URL" and of the start card. `enroll` registers a new account. */
export interface UrlRequest { name: string, url: string, provider: string, enroll: boolean }
/** A sign-in that is open in the browser, or that ran out of time (`late`). */
export interface SignIn {
  identifier: string
  name: string
  enroll: boolean
  late: boolean
  /** The registration of a new account is done; one more sign-in connects it. */
  registered: boolean
  /** The account was registered in this session, so it exists at the controller. */
  known: boolean
  /** Null after "Login again" of an identity that is already listed. */
  request: UrlRequest | null
}

/** Status poll interval; daemon events trigger extra refreshes in between. */
const POLL_MS = 15_000
/** Next try after a failed read, so the page recovers soon after the daemon starts. */
const RETRY_MS = 5_000

// One state for all pages, so a page change keeps the last status and the
// pause state, and only one poll timer and one set of listeners run.
const status = ref<StatusView | null>(null)
const error = ref<string | null>(null)
const paused = ref(false)
const pauseBusy = ref(false)
/** Identifiers whose login start runs; each login keeps its own entry. */
const loginBusy = ref(new Set<string>())
const actionError = ref<string | null>(null)
/** The backend allows one open sign-in at a time, so one entry is enough. */
const signIn = shallowRef<SignIn | null>(null)
let signInTimer: ReturnType<typeof setTimeout> | undefined
/** Identifiers of the accounts that were registered in this session. */
const registered = ref(new Set<string>())
// Last external login provider per identity; kept across app starts because
// the daemon clears the provider list once a login succeeds.
const PROVIDERS_KEY = 'ziti-desktop.login-providers'
const knownProviders = ref<Record<string, string | null>>(readProviders())

function readProviders(): Record<string, string | null> {
  try {
    return JSON.parse(localStorage.getItem(PROVIDERS_KEY) ?? '{}')
  }
  catch {
    return {}
  }
}
/** Extra reads after a login: the daemon loads the services a moment later. */
const FOLLOW_UP_MS = [500, 1_500, 3_000, 6_000]

/** Read the status again at each `FOLLOW_UP_MS` step. */
function followUp() {
  for (const ms of FOLLOW_UP_MS)
    setTimeout(() => void refresh(), ms)
}

let users = 0
let timer: ReturnType<typeof setInterval> | undefined
let retry: ReturnType<typeof setTimeout> | undefined
let unlisteners: Promise<UnlistenFn[]> | undefined

// Counts status requests; only the reply of the newest one is shown.
let statusRequest = 0

async function refresh() {
  const mine = ++statusRequest
  try {
    const reply = await invoke<StatusView>('tunnel_status')
    if (mine !== statusRequest)
      return
    status.value = reply
    error.value = null
    followSignIn(reply.identities)
    const next = rememberProviders(knownProviders.value, status.value.identities)
    if (JSON.stringify(next) !== JSON.stringify(knownProviders.value)) {
      knownProviders.value = next
      localStorage.setItem(PROVIDERS_KEY, JSON.stringify(next))
    }
  }
  catch (e) {
    if (mine !== statusRequest)
      return
    error.value = String(e)
    clearTimeout(retry)
    if (users > 0)
      retry = setTimeout(() => void refresh(), RETRY_MS)
  }
}

/** Bring the notice about an open sign-in up to date with the status. */
function followSignIn(identities: IdentityView[]) {
  const open = signIn.value
  if (!open)
    return
  if (!open.registered && registrationDone(open, identities)) {
    registered.value.add(open.identifier)
    clearTimeout(signInTimer)
    signIn.value = { ...open, late: false, registered: true }
  }
  else if (signInDone(open, identities)) {
    dismissSignIn()
  }
}

/** Remember an open sign-in; it counts as failed when it is not done after the limit of the daemon. */
function watchSignIn(started: Omit<SignIn, 'late' | 'registered' | 'known'>) {
  dismissSignIn()
  const open = { ...started, late: false, registered: false, known: registered.value.has(started.identifier) }
  signIn.value = open
  signInTimer = setTimeout(async () => {
    await refresh()
    if (signIn.value !== open)
      return
    if (signInDone(open, status.value?.identities ?? [], true))
      dismissSignIn()
    else
      signIn.value = { ...open, late: true }
  }, SIGN_IN_LIMIT_MS)
}

function dismissSignIn() {
  clearTimeout(signInTimer)
  signIn.value = null
}

/** Add an identity by controller URL; its sign-in page opens in the browser. Throws the refusal. */
async function addByUrl(request: UrlRequest) {
  try {
    const identifier = await invoke<string>('add_identity_url', { ...request })
    watchSignIn({ identifier, name: request.name, enroll: request.enroll, request })
  }
  finally {
    void refresh()
  }
}

/** Start a timed out sign-in again, or the second one of a new account; a listed identity uses its login button. */
async function retrySignIn() {
  const last = signIn.value
  if (!last)
    return
  const identity = status.value?.identities.find(i => i.identifier === last.identifier)
  if (identity)
    return login(identity)
  if (!last.request)
    return dismissSignIn()
  actionError.value = null
  try {
    await addByUrl(last.request)
  }
  catch (e) {
    actionError.value = String(e)
  }
}

/** Run one daemon command; a refusal lands in `actionError`. Resolves to true on success. */
async function run(command: string, args?: Record<string, unknown>) {
  actionError.value = null
  try {
    await invoke(command, args)
    return true
  }
  catch (e) {
    actionError.value = String(e)
    return false
  }
}

/** Return the external login button of an identity: expired login or refresh of an active one. */
function loginButton(identity: IdentityView) {
  return loginAction(identity, knownProviders.value) as { provider: string | null, label: string } | null
}

async function login(identity: IdentityView) {
  const action = loginButton(identity)
  if (!action || loginBusy.value.has(identity.identifier))
    return
  loginBusy.value.add(identity.identifier)
  // A refresh of a running login needs no notice: the identity stays connected.
  const expired = identity.health === 'ext_login_expired'
  try {
    if (await run('external_login', { identifier: identity.identifier, provider: action.provider })) {
      if (expired)
        watchSignIn({ identifier: identity.identifier, name: identity.name, enroll: false, request: null })
      await refresh()
      followUp()
    }
  }
  finally {
    loginBusy.value.delete(identity.identifier)
  }
}

/** Start the TOTP enrollment of an identity; null when the daemon refused it. */
async function mfaEnroll(identity: IdentityView) {
  actionError.value = null
  try {
    return await invoke<EnrollmentView>('mfa_enroll', { identifier: identity.identifier })
  }
  catch (e) {
    actionError.value = String(e)
    return null
  }
}

/**
 * Confirm the enrollment (`verify`) or send a code for a login or posture
 * check. Resolves to null on success, else to the error text of the backend.
 */
async function mfaCode(identity: IdentityView, code: string, verify: boolean): Promise<string | null> {
  try {
    await invoke('mfa_code', { identifier: identity.identifier, code, verify })
  }
  catch (e) {
    return String(e)
  }
  await refresh()
  followUp()
  return null
}

async function togglePause() {
  pauseBusy.value = true
  try {
    await run(paused.value ? 'reconnect_all' : 'disconnect_all')
    await refresh()
  }
  finally {
    pauseBusy.value = false
  }
}

async function setEnabled(identity: IdentityView, on: boolean) {
  await run('set_identity_enabled', { identifier: identity.identifier, on })
  await refresh()
}

/** Remove an identity; resolves to false when the daemon refused. */
async function remove(identity: IdentityView) {
  const removed = await run('remove_identity', { identifier: identity.identifier })
  if (removed && signIn.value?.identifier === identity.identifier)
    dismissSignIn()
  return removed
}

function start() {
  void refresh()
  invoke<boolean>('pause_state').then(p => paused.value = p).catch(() => {})
  timer = setInterval(refresh, POLL_MS)
  // The backend emits these events for each daemon event and pause change.
  unlisteners = Promise.all([
    listen('tunnel-event', refresh),
    listen<boolean>('pause-changed', (e) => {
      paused.value = e.payload
      void refresh()
    }),
  ])
}

function stop() {
  clearInterval(timer)
  clearTimeout(retry)
  void unlisteners?.then(list => list.forEach(u => u()))
}

/**
 * Shared tunnel status: read when the first page mounts, every 15 s and
 * after each daemon event; stops when the last page unmounts. Also the
 * external login, the identity commands and the pause state.
 */
export function useTunnelStatus() {
  onMounted(() => {
    if (users++ === 0)
      start()
  })
  onBeforeUnmount(() => {
    if (--users === 0)
      stop()
  })
  return { status, error, paused, pauseBusy, loginBusy, actionError, signIn, registered, addByUrl, retrySignIn, dismissSignIn, refresh, login, loginButton, mfaEnroll, mfaCode, togglePause, setEnabled, remove }
}
