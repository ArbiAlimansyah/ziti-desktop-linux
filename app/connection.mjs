/**
 * Plain words for a failed connection to the daemon. The backend sends the
 * error as text (`IpcError` in `ipc/client.rs`), so the kinds are read from
 * its prefixes and from the error numbers of the system, which stay the same
 * in every language.
 */

const ASK_SUPPORT = 'ask your IT support and send them the text under "Details".'

const PROBLEMS = {
  stopped: {
    title: 'The Tunnel service is not running',
    body: `Wait a minute, then restart the computer. If this message comes back, ${ASK_SUPPORT}`,
  },
  denied: {
    title: 'You have no access to the Tunnel service',
    body: `Wait a minute, then log out and log in again. If this message comes back, ${ASK_SUPPORT}`,
  },
  // No advice to restart: another program may pose as the daemon.
  untrusted: {
    title: 'The app does not trust the Tunnel service',
    body: `Something on this computer is not set up as expected. You cannot repair this yourself: ${ASK_SUPPORT}`,
  },
  timeout: {
    title: 'The Tunnel service does not answer',
    body: `The app keeps trying. If this message stays for more than a minute, restart the computer. If it comes back, ${ASK_SUPPORT}`,
  },
  other: {
    title: 'The app cannot read the state of the Tunnel',
    body: `The app keeps trying. If this message stays, ${ASK_SUPPORT}`,
  },
}

/**
 * Name the kind of a failed connection.
 * @param {string} error error text of the backend
 * @returns {keyof typeof PROBLEMS} kind of the problem
 */
export function connectionKind(error) {
  if (error.startsWith('tunnel socket not trusted'))
    return 'untrusted'
  if (error.startsWith('the tunnel does not answer') || error.startsWith('the tunnel did not answer in time'))
    return 'timeout'
  if (!error.startsWith('tunnel socket not reachable'))
    return 'other'
  // ENOENT and ECONNREFUSED: no daemon listens on the socket.
  if (/\(os error (?:2|111)\)/.test(error))
    return 'stopped'
  return /\(os error (?:1|13)\)/.test(error) ? 'denied' : 'other'
}

/**
 * Return title and next step for a failed connection.
 * @param {string} error error text of the backend
 * @returns {{ title: string, body: string }} text for the window
 */
export function describeConnection(error) {
  return PROBLEMS[connectionKind(error)]
}
