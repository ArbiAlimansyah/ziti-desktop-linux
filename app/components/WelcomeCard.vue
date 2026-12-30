<script setup lang="ts">
import type { EnrollmentDefaults } from '../composables/enrollmentDefaults'
import { onMounted, ref } from 'vue'
import { enrollmentDefaults } from '../composables/enrollmentDefaults'
import { useTunnelStatus } from '../composables/useTunnelStatus'

const emit = defineEmits<{ addByUrl: [] }>()
// The daemon lists the identity before the sign-in is done, and this card goes
// away then. Errors and the open sign-in go to the page, which stays.
const { actionError, addByUrl } = useTunnelStatus()

const defaults = ref<EnrollmentDefaults | null>(null)
const loaded = ref(false)
const busy = ref<'known' | 'new' | null>(null)

onMounted(async () => {
  defaults.value = await enrollmentDefaults()
  loaded.value = true
})

/** `new` registers the user at the controller, `known` uses the existing registration. */
async function signIn(mode: 'known' | 'new') {
  if (!defaults.value)
    return
  busy.value = mode
  actionError.value = null
  try {
    const { name, controllerUrl: url, provider } = defaults.value
    await addByUrl({ name, url, provider, enroll: mode === 'new' })
  }
  catch (e) {
    actionError.value = String(e)
  }
  finally {
    busy.value = null
  }
}
</script>

<template>
  <SettingsProblem v-if="defaults?.problem" :problem="defaults.problem" />
  <div v-if="defaults?.controllerUrl && defaults.name" class="welcome">
    <h2 class="card-title">
      Sign in to start
    </h2>
    <p class="muted">
      Your browser opens the sign-in page of your company. Have your password and your phone ready: you have one minute to finish the sign-in.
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
  </div>
  <div v-else-if="loaded" class="welcome">
    <h2 class="card-title">
      Sign in to start
    </h2>
    <p class="muted">
      Choose "Add by URL" and enter the controller address. Your IT support can tell you the address.
    </p>
    <div class="welcome__actions">
      <UiButton @click="emit('addByUrl')">
        Add by URL
      </UiButton>
    </div>
    <p class="muted">
      Did you get a file that ends in .jwt instead? Choose "Add identity" above and open the file.
    </p>
  </div>
</template>
