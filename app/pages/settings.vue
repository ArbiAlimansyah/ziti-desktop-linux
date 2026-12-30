<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core'
import { onMounted, ref } from 'vue'
import { useSeoMeta } from '#imports'
import { useAppInfo } from '../composables/useAppInfo'
import { useDnsCheck } from '../composables/useDnsCheck'
import { useSettings } from '../composables/useSettings'
import { useTunnelStatus } from '../composables/useTunnelStatus'
import { THEME_OPTIONS as themes } from '../settings.mjs'

useSeoMeta({ title: 'Settings', description: 'Theme and notifications.' })

const settings = useSettings()
const { status, error } = useTunnelStatus()
const { info: appInfo } = useAppInfo()
const { check: dnsCheck, summary: dnsSummary } = useDnsCheck()

// The login item is the state; it is read from the system, not from the settings file.
const autostart = ref(false)
const autostartError = ref<string | null>(null)
onMounted(() => {
  invoke<boolean>('autostart_state').then(on => autostart.value = on).catch(e => autostartError.value = String(e))
})

async function setAutostart(on: boolean) {
  autostartError.value = null
  try {
    await invoke('set_autostart', { on })
    autostart.value = on
  }
  catch (e) {
    autostartError.value = String(e)
  }
}
</script>

<template>
  <section class="settings">
    <header class="page-head">
      <h1 class="page-title">
        Settings
      </h1>
      <p class="muted">
        Changes apply right away and stay on this computer.
      </p>
    </header>
    <UiCard class="panel">
      <h2 class="card-title">
        Appearance
      </h2>
      <UiFormField label="Theme" hint="System follows the desktop setting.">
        <UiSegmented v-model="settings.theme" :options="themes" aria-label="Theme" />
      </UiFormField>
    </UiCard>
    <UiCard class="panel">
      <h2 class="card-title">
        Startup
      </h2>
      <UiSwitch :model-value="autostart" @update:model-value="setAutostart">
        Start at login, hidden in the panel
      </UiSwitch>
      <p v-if="autostartError" class="muted">
        {{ autostartError }}
      </p>
    </UiCard>
    <UiCard class="panel">
      <h2 class="card-title">
        Notifications
      </h2>
      <p class="muted">
        Desktop notices while the window is closed or in the background.
      </p>
      <UiSwitch v-model="settings.notifyLogin">
        Expired external login
      </UiSwitch>
      <UiSwitch v-model="settings.notifyServices">
        Added or removed services
      </UiSwitch>
    </UiCard>
    <UiCard class="panel">
      <h2 class="card-title">
        Tunnel
      </h2>
      <p v-if="status && !error" class="muted">
        Version {{ status.daemon.version || 'unknown' }}, minimum {{ status.daemon.minimum }}.
        <span v-if="!status.daemon.supported">Update the package <code>ziti-edge-tunnel</code>.</span>
      </p>
      <p v-else class="muted">
        No connection to the Tunnel. The page "Identities" shows the reason.
      </p>
      <template v-if="status && !error && dnsCheck?.state !== 'unsupported'">
        <p class="muted">
          {{ dnsSummary }}
        </p>
        <DnsActions />
      </template>
    </UiCard>
    <UiCard class="panel">
      <h2 class="card-title">
        Help
      </h2>
      <p class="muted">
        Ziti Desktop version {{ appInfo?.version ?? 'unknown' }}.
      </p>
      <SupportReport />
    </UiCard>
  </section>
</template>
