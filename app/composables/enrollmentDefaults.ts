import { invoke } from '@tauri-apps/api/core'

export interface EnrollmentDefaults {
  controllerUrl: string
  provider: string
  name: string
  /** Path and reason of a settings file that cannot be used. */
  problem?: string | null
}

/** Read the prefill for a new identity; null when the backend has none. */
export function enrollmentDefaults() {
  return invoke<EnrollmentDefaults>('enrollment_defaults').catch(() => null)
}
