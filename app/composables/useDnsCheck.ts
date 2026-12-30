import { invoke } from '@tauri-apps/api/core'
import { computed, ref, watch } from 'vue'
import { describeDns, dnsNeedsAttention, dnsReport, dnsSummary, servicesKey } from '../dns.mjs'
import { useTunnelStatus } from './useTunnelStatus'

export interface DnsCheck {
  state: 'unsupported' | 'idle' | 'ok' | 'bypassed' | 'contested' | 'not_routed'
  tunnelInterface: string | null
  bypassed: { name: string, address: string, interface: string }[]
  contestedBy: string | null
  notRouted: string[]
  notRoutedCount: number
  checked: string[]
  helperRunning: boolean | null
}

/** Services arrive one after the other after a login, and the helper needs a moment. */
const SETTLE_MS = 6_000
/** A bad result counts only when a second check agrees. */
const CONFIRM_MS = 6_000
/** The network can change while the services stay the same. */
const REPEAT_MS = 5 * 60_000

const check = ref<DnsCheck | null>(null)
const busy = ref(false)
let timer: ReturnType<typeof setTimeout> | undefined
let lastKey: string | null = null
let run = 0

/** Plan the next check; a newer plan replaces an older one. */
function schedule(delay: number, confirming = false) {
  clearTimeout(timer)
  timer = setTimeout(() => void look(confirming), delay)
}

async function look(confirming: boolean) {
  const mine = ++run
  const result = await invoke<DnsCheck>('dns_check').catch(() => null)
  if (mine !== run)
    return
  if (dnsNeedsAttention(result) && !confirming && !dnsNeedsAttention(check.value)) {
    schedule(CONFIRM_MS, true)
    return
  }
  check.value = result
  schedule(REPEAT_MS)
}

/** Check now and show the result as it is. */
async function checkNow() {
  busy.value = true
  try {
    await look(true)
  }
  finally {
    busy.value = false
  }
}

/** Shared DNS check of the start page and the settings page. */
export function useDnsCheck() {
  const { status } = useTunnelStatus()
  watch(status, (s) => {
    const key = s ? servicesKey(s.identities) : null
    if (key === null || key === lastKey)
      return
    lastKey = key
    schedule(SETTLE_MS)
  }, { immediate: true })
  const warning = computed(() => describeDns(check.value))
  const summary = computed(() => dnsSummary(check.value))
  const report = () => check.value
    ? dnsReport(check.value, status.value?.daemon.version ?? '', new Date().toISOString())
    : null
  return { check, busy, warning, summary, report, checkNow }
}
