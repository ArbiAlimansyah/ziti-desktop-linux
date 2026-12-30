<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core'
import { nextTick, ref } from 'vue'

const report = ref<string | null>(null)
const message = ref<string | null>(null)
const busy = ref(false)
const box = ref<HTMLTextAreaElement | null>(null)

async function copy() {
  busy.value = true
  message.value = null
  try {
    report.value = await invoke<string>('support_report')
  }
  catch (e) {
    report.value = null
    message.value = `The app could not make the report: ${String(e)}`
    return
  }
  finally {
    busy.value = false
  }
  try {
    await navigator.clipboard.writeText(report.value)
    message.value = 'Copied. Paste the text into a message to your IT support.'
  }
  catch {
    // The web view can refuse a copy that starts some time after the click.
    message.value = 'The system refused the copy. The text is marked: press Ctrl+C to copy it.'
    await nextTick()
    box.value?.select()
  }
}
</script>

<template>
  <div class="support">
    <p class="muted">
      The report helps your IT support to find a problem. It names your identities and services, so send it only to them.
    </p>
    <UiButton size="sm" variant="soft" :loading="busy" @click="copy">
      Copy support report
    </UiButton>
    <p role="status" class="muted">
      {{ message }}
    </p>
    <textarea
      v-if="report"
      ref="box"
      :value="report"
      readonly
      rows="8"
      aria-label="Support report"
      class="support__text"
    />
  </div>
</template>

<style scoped>
.support { display: grid; justify-items: start; gap: .5rem; }
.support__text { width: 100%; box-sizing: border-box; padding: .5rem .75rem; border: 1px solid var(--prm-border); border-radius: var(--prm-radius-sm, .25rem); background: var(--prm-bg-muted); color: var(--prm-fg); font-family: monospace; font-size: var(--prm-text-sm); resize: vertical; }
</style>
