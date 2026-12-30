<script setup lang="ts">
import { ref, watch } from 'vue'
import { enrollmentDefaults } from '../composables/enrollmentDefaults'
import { useTunnelStatus } from '../composables/useTunnelStatus'
import { validIdentityName } from '../identities.mjs'

const emit = defineEmits<{ added: [] }>()
const open = defineModel<boolean>('open', { required: true })

const { addByUrl } = useTunnelStatus()

const MODES = [
  { value: 'known', label: 'Already registered' },
  { value: 'new', label: 'New account' },
]

const mode = ref('known')
const url = ref('')
const name = ref('')
const provider = ref('')
const error = ref<string | null>(null)
const problem = ref<string | null>(null)
const busy = ref(false)

watch(open, async (isOpen) => {
  if (!isOpen)
    return
  error.value = null
  name.value = ''
  const defaults = await enrollmentDefaults()
  problem.value = defaults?.problem ?? null
  // The account name of the user, so only the address has to be typed.
  name.value ||= defaults?.name ?? ''
  url.value ||= defaults?.controllerUrl ?? ''
  provider.value ||= defaults?.provider ?? ''
})

async function add() {
  error.value = null
  if (!validIdentityName(name.value)) {
    error.value = 'Name: use 1 to 64 letters, digits, ".", "_" or "-", not starting with ".".'
    return
  }
  busy.value = true
  try {
    await addByUrl({ name: name.value, url: url.value, provider: provider.value, enroll: mode.value === 'new' })
    open.value = false
    emit('added')
  }
  catch (e) {
    error.value = String(e)
    emit('added')
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <UiDialog v-model:open="open" title="Add by URL" description="Sign in with your identity provider in the browser.">
    <form id="add-url" class="url-form" @submit.prevent="add">
      <UiSegmented v-model="mode" :options="MODES" aria-label="Kind of account" />
      <UiFormField label="Controller URL">
        <UiInput v-model="url" type="url" placeholder="https://controller.example.com" aria-label="Controller URL" />
      </UiFormField>
      <UiFormField label="Name" hint="Names the identity on this computer.">
        <UiInput v-model="name" aria-label="Name of the new identity" />
      </UiFormField>
      <UiFormField label="Provider" hint="Empty uses the choice of the controller.">
        <UiInput v-model="provider" aria-label="Identity provider name" />
      </UiFormField>
      <SettingsProblem v-if="problem" :problem="problem" />
      <p class="muted">
        Have your password and your phone ready: finish the sign-in in the browser within one minute.
      </p>
      <p class="muted">
        Choose "New account" if you have never used this Tunnel, also not on another computer.
      </p>
      <p v-if="error" role="alert" class="form-error">
        {{ error }}
      </p>
    </form>
    <template #footer>
      <UiButton size="sm" variant="soft" @click="open = false">
        Cancel
      </UiButton>
      <UiButton size="sm" type="submit" form="add-url" :disabled="!url || !name || busy">
        {{ busy ? 'Adding…' : 'Sign in' }}
      </UiButton>
    </template>
  </UiDialog>
</template>
