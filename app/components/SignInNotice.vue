<script setup lang="ts">
import { computed, ref } from 'vue'
import { useTunnelStatus } from '../composables/useTunnelStatus'
import { describeSignIn } from '../signin.mjs'

const { signIn, status, retrySignIn, dismissSignIn } = useTunnelStatus()
const text = computed(() => signIn.value ? describeSignIn(signIn.value, status.value?.identities ?? []) : null)
const busy = ref(false)
const box = ref<HTMLElement | null>(null)

async function retry() {
  busy.value = true
  try {
    await retrySignIn()
  }
  finally {
    busy.value = false
  }
  // The button is gone after a new start; keep the keyboard focus here.
  if (!signIn.value?.late && !signIn.value?.registered)
    box.value?.focus()
}
</script>

<template>
  <div v-if="signIn && text" ref="box" tabindex="-1">
    <UiAlert :tone="signIn.late ? 'warning' : 'info'" :title="text.title">
      <p>{{ text.body }}</p>
      <p v-if="text.hint" class="sign-in__hint">
        {{ text.hint }}
      </p>
      <div v-if="signIn.late || signIn.registered" class="sign-in__actions">
        <UiButton size="sm" :loading="busy" @click="retry">
          {{ signIn.registered ? 'Sign in' : 'Try again' }}
        </UiButton>
        <UiButton size="sm" variant="ghost" :disabled="busy" @click="dismissSignIn">
          Dismiss
        </UiButton>
      </div>
    </UiAlert>
  </div>
</template>

<style scoped>
.sign-in__hint { margin-top: .5rem; }
.sign-in__actions { display: flex; flex-wrap: wrap; gap: .5rem; margin-top: .75rem; }
</style>
