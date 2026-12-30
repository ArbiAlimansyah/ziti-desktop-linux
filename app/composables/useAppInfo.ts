import { invoke } from '@tauri-apps/api/core'
import { onBeforeUnmount, onMounted, ref } from 'vue'

export interface AppInfo {
  version: string
  /** The program file was replaced since the app started. */
  updatePending: boolean
}

const info = ref<AppInfo | null>(null)

async function read() {
  info.value = await invoke<AppInfo>('app_info').catch(() => info.value)
}

/**
 * Shared version of the app. It is read again when the window comes to the
 * front, because an update can arrive while the app runs hidden for weeks.
 */
export function useAppInfo() {
  onMounted(() => {
    void read()
    window.addEventListener('focus', read)
  })
  onBeforeUnmount(() => window.removeEventListener('focus', read))
  return { info }
}
