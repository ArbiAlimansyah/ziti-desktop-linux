<script setup lang="ts">
/** Path and reason of an enrollment settings file that the backend cannot use. */
defineProps<{ problem: string }>()
</script>

<template>
  <UiAlert tone="warning" compact>
    <span>The sign-in settings of this computer have a mistake. Tell your IT support: {{ problem }}</span>
  </UiAlert>
</template>
