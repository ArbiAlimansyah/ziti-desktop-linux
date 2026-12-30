<script setup lang="ts">
import { ref } from 'vue'
import { useDnsCheck } from '../composables/useDnsCheck'

const { busy, check, checkNow, report } = useDnsCheck()
const copied = ref<string | null>(null)

async function copy() {
  const text = report()
  if (!text)
    return
  try {
    await navigator.clipboard.writeText(text)
    copied.value = 'Copied'
  }
  catch {
    copied.value = 'The system refused the copy'
  }
  setTimeout(() => copied.value = null, 3_000)
}
</script>

<template>
  <div class="dns-actions">
    <UiButton size="sm" variant="soft" :loading="busy" @click="checkNow">
      Check again
    </UiButton>
    <UiButton size="sm" variant="ghost" :disabled="!check" @click="copy">
      {{ copied ?? 'Copy details' }}
    </UiButton>
  </div>
</template>
