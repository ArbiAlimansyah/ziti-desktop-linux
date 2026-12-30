<script setup lang="ts">
import { computed } from 'vue'
import { describeConnection } from '../connection.mjs'

const props = defineProps<{ error: string }>()
const problem = computed(() => describeConnection(props.error))
</script>

<template>
  <ProblemAlert :title="problem.title" :details="error">
    {{ problem.body }}
  </ProblemAlert>
</template>
