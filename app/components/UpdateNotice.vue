<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core'
import { ref } from 'vue'
import { useAppInfo } from '../composables/useAppInfo'

const { info } = useAppInfo()
const busy = ref(false)
const failure = ref<string | null>(null)

async function restart() {
  busy.value = true
  failure.value = null
  try {
    await invoke('restart_app')
  }
  catch {
    failure.value = 'The app did not restart. Choose "Quit" in the panel menu of the app, then open it again.'
    busy.value = false
  }
}
</script>

<template>
  <UiAlert v-if="info?.updatePending" title="An update is installed" class="update-notice">
    <p>Restart the app to use the new version. The Tunnel keeps running.</p>
    <p v-if="failure">
      {{ failure }}
    </p>
    <UiButton size="sm" :loading="busy" class="update-notice__button" @click="restart">
      Restart the app
    </UiButton>
  </UiAlert>
</template>

<style scoped>
.update-notice { margin-bottom: var(--space-section); }
.update-notice__button { margin-top: .75rem; }
</style>
