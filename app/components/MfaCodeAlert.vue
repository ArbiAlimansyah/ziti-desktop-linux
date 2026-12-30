<script setup lang="ts">
import type { IdentityView } from '../composables/useTunnelStatus'
import { computed, nextTick, ref, watch } from 'vue'
import { useTunnelStatus } from '../composables/useTunnelStatus'
import { mayHaveMfa, mfaCodeFailure, mfaStep } from '../health.mjs'

const props = defineProps<{ identity: IdentityView }>()
const emit = defineEmits<{ setup: [] }>()
const { mfaCode } = useTunnelStatus()

/** The user has an authenticator already, so the code is asked instead of a setup. */
const haveCode = ref(false)
const choice = computed(() => mayHaveMfa(props.identity))
const step = computed(() => choice.value && haveCode.value ? 'code' : mfaStep(props.identity))
const codeInput = ref<{ $el?: HTMLElement } | null>(null)
const code = ref('')
const busy = ref(false)
const failure = ref<string | null>(null)

watch(() => props.identity.identifier, () => {
  code.value = ''
  failure.value = null
  haveCode.value = false
})

async function enterCode() {
  haveCode.value = true
  await nextTick()
  codeInput.value?.$el?.focus()
}

async function sendCode() {
  busy.value = true
  try {
    const error = await mfaCode(props.identity, code.value, false)
    failure.value = error && mfaCodeFailure(error, 'The code was not accepted. Wait for the next code and try again.')
    if (!error)
      code.value = ''
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <UiAlert v-if="step === 'enroll'" tone="warning" class="mfa-alert">
    <div class="mfa-alert__row">
      <div>
        <strong>MFA setup needed</strong>
        <p>This identity needs a code from an authenticator app before its services connect.</p>
        <p v-if="choice">
          Did you set this up before, also on another computer? Then use the code from that app.
        </p>
      </div>
      <div class="mfa-alert__form">
        <UiButton size="sm" @click="emit('setup')">
          Set up MFA
        </UiButton>
        <UiButton v-if="choice" size="sm" variant="soft" @click="enterCode">
          I already have a code
        </UiButton>
      </div>
    </div>
  </UiAlert>

  <UiAlert v-else-if="step === 'code' || step === 'renew'" :tone="step === 'code' ? 'warning' : 'info'" class="mfa-alert">
    <form class="mfa-alert__row" @submit.prevent="sendCode">
      <div>
        <strong>{{ step === 'code' ? 'MFA code needed' : 'MFA code due soon' }}</strong>
        <p>Enter the current code from your authenticator app.</p>
      </div>
      <div class="mfa-alert__form">
        <UiInput
          ref="codeInput"
          v-model="code"
          size="sm"
          inputmode="numeric"
          autocomplete="one-time-code"
          maxlength="16"
          placeholder="123456"
          aria-label="MFA code"
          :error="failure !== null"
          class="mfa-alert__code"
          @input="failure = null"
        />
        <UiButton size="sm" type="submit" :loading="busy" :disabled="code.trim().length < 6">
          Send
        </UiButton>
        <UiButton v-if="choice" size="sm" variant="ghost" :disabled="busy" @click="haveCode = false">
          Back
        </UiButton>
      </div>
    </form>
    <p v-if="failure" class="mfa-alert__error">
      {{ failure }}
    </p>
  </UiAlert>
</template>

<style scoped>
.mfa-alert { margin-block: .5rem 1rem; }
.mfa-alert p { margin: .125rem 0 0; color: var(--prm-fg-muted); font-size: var(--prm-text-sm); }
.mfa-alert__row { display: flex; gap: 1rem; align-items: center; justify-content: space-between; flex-wrap: wrap; }
.mfa-alert__form { display: flex; gap: .5rem; align-items: center; }
.mfa-alert__code { width: 8rem; font-variant-numeric: tabular-nums; letter-spacing: .1em; }
.mfa-alert__error { color: var(--prm-danger) !important; }
</style>
