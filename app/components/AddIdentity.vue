<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core'
import { computed, ref } from 'vue'
import { controllerOfToken, nameFromTokenFile, validIdentityName } from '../identities.mjs'

const emit = defineEmits<{ added: [] }>()

const newName = ref('')
const jwt = ref('')
const tokenFile = ref('')
const addError = ref<string | null>(null)
const adding = ref(false)
const byUrl = ref(false)
const url = ref('')
const provider = ref('')
const controller = computed(() => jwt.value ? controllerOfToken(jwt.value) : null)

async function pickToken(event: Event) {
  const file = (event.target as HTMLInputElement).files?.[0]
  addError.value = null
  if (!file)
    return
  tokenFile.value = file.name
  jwt.value = await file.text()
  if (!newName.value)
    newName.value = nameFromTokenFile(file.name)
}

function toggleUrl() {
  byUrl.value = !byUrl.value
  addError.value = null
  jwt.value = ''
  tokenFile.value = ''
}

async function add() {
  addError.value = null
  if (!validIdentityName(newName.value)) {
    addError.value = 'Use 1 to 64 letters, digits, ".", "_" or "-", not starting with ".".'
    return
  }
  adding.value = true
  try {
    if (byUrl.value) {
      await invoke('add_identity_url', { name: newName.value, url: url.value, provider: provider.value })
      url.value = ''
      provider.value = ''
      byUrl.value = false
    }
    else {
      await invoke('add_identity', { name: newName.value, jwt: jwt.value })
    }
    jwt.value = ''
    newName.value = ''
    tokenFile.value = ''
    emit('added')
  }
  catch (e) {
    addError.value = String(e)
  }
  finally {
    adding.value = false
  }
}
</script>

<template>
  <form class="id-add" @submit.prevent="add">
    <label v-if="!byUrl" class="id-add__file" :class="{ 'id-add__file--picked': tokenFile }" title="The .jwt enrollment token you got from your Ziti admin.">
      <input type="file" accept=".jwt,.txt" class="visually-hidden" @change="pickToken">
      <UiIcon v-if="tokenFile" name="check" />
      <svg v-else class="id-add__plus" viewBox="0 0 24 24" width="16" height="16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round">
        <path d="M12 5v14M5 12h14" />
      </svg>
      <span class="id-add__file-text">{{ tokenFile || 'Add identity' }}</span>
    </label>
    <UiButton size="sm" type="button" :disabled="adding" @click="toggleUrl">
      {{ byUrl ? 'Cancel' : 'Add by URL' }}
    </UiButton>
    <template v-if="byUrl">
      <UiInput v-model="url" size="sm" type="url" placeholder="https://controller.example.com" aria-label="Controller URL" class="id-add__url" />
      <UiInput v-model="newName" size="sm" placeholder="Name" aria-label="Name of the new identity" class="id-add__name" />
      <UiInput v-model="provider" size="sm" placeholder="Provider (optional)" aria-label="Identity provider name" class="id-add__name" />
      <UiButton size="sm" type="submit" :disabled="!url || !newName || adding">
        {{ adding ? 'Adding…' : 'Add identity' }}
      </UiButton>
    </template>
    <template v-if="tokenFile">
      <UiInput v-model="newName" size="sm" placeholder="Name" aria-label="Name of the new identity" class="id-add__name" />
      <UiButton size="sm" type="submit" :disabled="!jwt || !newName || adding">
        {{ adding ? 'Enrolling…' : 'Add identity' }}
      </UiButton>
    </template>
    <p v-if="tokenFile" class="id-add__controller">
      {{ controller ? `Controller: ${controller}` : 'The token names no controller address.' }}
    </p>
    <p v-if="addError" class="form-error">
      {{ addError }}
    </p>
  </form>
</template>
