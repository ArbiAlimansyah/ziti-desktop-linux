<script setup lang="ts">
/** A problem in plain words; the text for the support stays behind "Details". */
defineProps<{ title: string, details: string }>()
</script>

<template>
  <UiAlert tone="danger" :title="title">
    <p class="problem__text">
      <slot />
    </p>
    <UiCollapse title="Details">
      <p class="problem__details">
        <code>{{ details }}</code>
      </p>
    </UiCollapse>
  </UiAlert>
</template>

<style scoped>
.problem__text { margin: .5rem 0 .75rem; color: var(--prm-fg); }
.problem__details { margin: 0; padding: 0 1rem 1rem; color: var(--prm-fg); overflow-wrap: anywhere; user-select: text; }
</style>
