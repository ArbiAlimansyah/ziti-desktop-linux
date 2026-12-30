/**
 * Texts and rules for a sign-in that is open in the browser.
 *
 * The daemon waits 60 seconds for the browser, and it reports no failure after
 * it has handed out the address of the sign-in page. So the window watches the
 * identity and says after that time that the attempt is over.
 */
import { neverSignedIn } from './health.mjs'

/** Time after which an open sign-in cannot succeed any more; matches the login gate of the backend. */
export const SIGN_IN_LIMIT_MS = 62_000

/**
 * Return true when an open sign-in needs no notice any more: its identity
 * waits for no external login. A new account is listed only after its sign-in,
 * and until the daemon asks for the second one it only shows no services.
 * `over` is true when the time limit has passed, then nothing more follows.
 */
export function signInDone(signIn, identities, over = signIn.late) {
  const identity = identities.find(i => i.identifier === signIn.identifier)
  if (identity === undefined || identity.health === 'ext_login_expired')
    return false
  return over || !signIn.enroll || identity.health !== 'no_services'
}

/**
 * Return true when the registration of a new account is done. The sign-in in
 * the browser only registered it, and connecting needs one more.
 */
export function registrationDone(signIn, identities) {
  return signIn.enroll && identities.some(i => i.identifier === signIn.identifier && i.health === 'ext_login_expired')
}

/** Return title, text and an optional hint for an open or a timed out sign-in. */
export function describeSignIn(signIn, identities) {
  if (signIn.registered) {
    return {
      title: 'Your account is registered',
      body: `Sign in once more to connect ${signIn.name}. The browser opens again.`,
      hint: null,
    }
  }
  if (!signIn.late) {
    return {
      title: 'Finish the sign-in in the browser within one minute',
      body: signIn.enroll ? 'This registers your account. Come back here afterwards.' : `${signIn.name} connects here afterwards.`,
      hint: null,
    }
  }
  return {
    title: 'The sign-in took too long',
    body: `The Tunnel waits one minute for the browser, and ${signIn.name} is not signed in. Have your password and your phone ready, then try again.`,
    hint: accountHint(signIn, identities),
  }
}

/** Say which other kind of sign-in may be the right one after a failure. */
function accountHint(signIn, identities) {
  if (signIn.enroll)
    return 'Have you used this Tunnel before, also on another computer? Then use "Sign in" or "Already registered" instead.'
  const identity = identities.find(i => i.identifier === signIn.identifier)
  if (signIn.known || (identity && !neverSignedIn(identity)))
    return null
  const step = identity ? `Remove ${signIn.name} and add it again with` : 'Use'
  return `Have you never used this Tunnel before? Then your account may not be registered yet. ${step} "First time here" or "New account".`
}
