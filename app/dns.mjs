/** Texts for the DNS check of the Rust backend (`dns/check.rs`). */

const OK_STATES = new Set(['ok', 'idle', 'unsupported'])

/** Return true when the user has to know about the result. */
export function dnsNeedsAttention(check) {
  return Boolean(check) && !OK_STATES.has(check.state)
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
