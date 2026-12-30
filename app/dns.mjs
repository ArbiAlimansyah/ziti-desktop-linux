/** Texts for the DNS check of the Rust backend (`dns/check.rs`). */

const OK_STATES = new Set(['ok', 'idle', 'unsupported'])

/** Return true when the user has to know about the result. */
export function dnsNeedsAttention(check) {
  return Boolean(check) && !OK_STATES.has(check.state)
}

/** States that let a network answer for names of the Tunnel; they get a desktop notice. */
const ALERT_STATES = new Set(['bypassed', 'contested'])

/**
 * Decide about a desktop notice after a look at the DNS state: `confirm` asks
 * for a second look soon, `alert` for the notice, null for nothing. One problem
 * gives one notice; only a change from `contested` to the worse `bypassed`
 * gives a second one, because the two can take turns on the same network.
 * @param {string | null} state state of this look
 * @param {string | null} previous state of the look before
 * @param {string | null} alerted state of the last notice, null after a recovery
 * @returns {'confirm' | 'alert' | null} next step
 */
export function dnsAlertStep(state, previous, alerted) {
  if (!ALERT_STATES.has(state) || state === alerted || alerted === 'bypassed')
    return null
  return ALERT_STATES.has(previous) ? 'alert' : 'confirm'
}

/** What to do about a missing or stopped helper service, or nothing when it runs. */
function helperAdvice(check) {
  if (check.helperRunning === false)
    return ' The service that prevents this does not run. Ask your administrator to start ziti-desktop-helper.'
  if (check.helperRunning === null)
    return ' The .deb package of this app contains a service that prevents this.'
  return ''
}

/**
 * Return title, text and the affected names for the warning on the start page,
 * or null when nothing is wrong.
 */
export function describeDns(check) {
  if (!dnsNeedsAttention(check))
    return null
  if (check.state === 'bypassed') {
    return {
      title: 'Some addresses bypass the Tunnel',
      body: `The network answered for names that belong to the Tunnel, so programs connect outside of it. Sites can time out or refuse you.${helperAdvice(check)}`,
      names: check.bypassed.map(b => `${b.name} → ${b.address} (${b.interface})`),
    }
  }
  if (check.state === 'contested') {
    return {
      title: 'Another connection handles addresses of the Tunnel',
      body: `The interface ${check.contestedBy} claims the same names. If it belongs to another VPN, switch that off when a service does not answer.`,
      names: [],
    }
  }
  if (check.state !== 'not_routed') {
    // `failed`, and any state this window does not know.
    return {
      title: 'The DNS check did not work',
      body: 'The app cannot tell if programs reach your services through the Tunnel. Choose "Check again". If this message stays, choose "Copy details" and send the text to your IT support.',
      names: [],
    }
  }
  const more = check.notRoutedCount - check.notRouted.length
  return {
    title: 'Some addresses can bypass the Tunnel',
    body: `The system also asks the DNS server of the network for these names.${helperAdvice(check)}`,
    names: more > 0 ? [...check.notRouted, `and ${more} more`] : check.notRouted,
  }
}

/** One line for the settings page. */
export function dnsSummary(check) {
  if (!check)
    return 'DNS was not checked yet.'
  switch (check.state) {
    case 'ok': return 'DNS: all service names use the Tunnel.'
    case 'idle': return 'DNS: no active service has a name to check.'
    case 'unsupported': return 'DNS: this system does not use systemd-resolved and is not checked.'
    case 'failed': return `DNS: the check did not work${check.error ? ` (${check.error})` : ''}.`
    default: return `DNS: ${describeDns(check).title.toLowerCase().replace('tunnel', 'Tunnel')}.`
  }
}

/** Plain text for the support. It holds no login data and at most a few names. */
export function dnsReport(check, daemonVersion, time) {
  const list = items => items.length ? items.join(', ') : 'none'
  return [
    `Time: ${time}`,
    `Tunnel version: ${daemonVersion || 'unknown'}`,
    `DNS state: ${check.state}`,
    ...(check.error ? [`Check error: ${check.error}`] : []),
    `Tunnel interface: ${check.tunnelInterface ?? 'none'}`,
    `Helper service: ${{ true: 'running', false: 'stopped' }[check.helperRunning] ?? 'not installed'}`,
    `Checked names: ${list(check.checked)}`,
    `Answers outside the Tunnel: ${list(check.bypassed.map(b => `${b.name} = ${b.address} on ${b.interface}`))}`,
    `Names without a route: ${check.notRoutedCount}${check.notRouted.length ? ` (${check.notRouted.join(', ')})` : ''}`,
    `Other interface: ${check.contestedBy ?? 'none'}`,
  ].join('\n')
}

/**
 * Text that changes when names can appear or go away: the active identities
 * and their services. The check runs again when it changes.
 */
export function servicesKey(identities) {
  return identities
    .filter(i => i.active)
    .map(i => `${i.identifier}:${i.services.map(s => s.name).join(',')}`)
    .join('|')
}
