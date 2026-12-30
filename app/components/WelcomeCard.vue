<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core'
import { onMounted, ref } from 'vue'
import { useTunnelStatus } from '../composables/useTunnelStatus'

// The daemon lists the identity before the sign-in is done, and this card goes
// away then. Errors go to the page, which stays.
const { actionError, refresh } = useTunnelStatus()

interface Defaults { controllerUrl: string, provider: string, name: string }

const defaults = ref<Defaults | null>(null)
const busy = ref<'known' | 'new' | null>(null)
const waiting = ref(false)

onMounted(async () => {
  defaults.value = await invoke<Defaults>('enrollment_defaults').catch(() => null)
})

/** `new` registers the user at the controller, `known` uses the existing registration. */
async function signIn(mode: 'known' | 'new') {
  if (!defaults.value)
    return
  busy.value = mode
  waiting.value = false
  actionError.value = null
  try {
    const { name, controllerUrl: url, provider } = defaults.value
    await invoke('add_identity_url', { name, url, provider, enroll: mode === 'new' })
    waiting.value = true
  }
  catch (e) {
    actionError.value = String(e)
  }
  finally {
    busy.value = null
    void refresh()
  }
}
</script>

<template>
  <div v-if="defaults?.controllerUrl && defaults.name" class="welcome">
    <h2 class="card-title">
      Sign in to start
    </h2>
    <p class="muted">
      Your browser opens the sign-in page of your company. Nothing else needs to be set up.
    </p>
    <div class="welcome__actions">
      <UiButton :loading="busy === 'known'" :disabled="busy !== null" @click="signIn('known')">
        Sign in
      </UiButton>
      <UiButton variant="soft" :loading="busy === 'new'" :disabled="busy !== null" @click="signIn('new')">
        First time here
      </UiButton>
    </div>
    <p class="muted">
      Choose "First time here" if you have never used this Tunnel, also not on another computer.
    </p>
    <p v-if="waiting" class="muted">
      Finish the sign-in in the browser. Your identity appears here afterwards.
    </p>
  </div>
  <p v-else class="muted">
    The Tunnel has no identities yet. Add one with "Add identity" above.
  </p>
</template>
