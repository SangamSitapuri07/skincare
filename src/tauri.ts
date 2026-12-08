/**
 * Thin, typed wrapper around the Rust commands. Kept in one place so the rest
 * of the UI never touches `invoke` strings and so browser-only runs (vite
 * preview, no Tauri) fail predictably instead of throwing.
 */
import { invoke, isTauri } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

export type ProtectionPayload = {
  enabled: boolean
  error: string | null
  support: string
}

export const runningInTauri = isTauri()

/**
 * In a plain browser there is nothing to protect — a page inside a tab is
 * always part of the recording. Report that honestly rather than faking a
 * toggle that does nothing.
 */
function requireTauri(action: string): never {
  throw new Error(`${action} needs the desktop app; a browser tab is always recorded.`)
}

export async function setCaptureProtection(enabled: boolean): Promise<boolean> {
  if (!runningInTauri) requireTauri('Capture protection')
  return invoke<boolean>('set_capture_protection', { enabled })
}

export async function protectionStatus(): Promise<ProtectionPayload> {
  if (!runningInTauri) {
    return {
      enabled: false,
      error: null,
      support: 'Browser tab: every web page is captured by screen recorders. Run the Tauri app instead.'
    }
  }
  return invoke<ProtectionPayload>('protection_status')
}

export async function hidePanel(): Promise<void> {
  if (!runningInTauri) return
  await invoke('hide_panel')
}

export async function setClickThrough(enabled: boolean): Promise<void> {
  if (!runningInTauri) requireTauri('Click-through')
  await invoke('set_click_through', { enabled })
}

export async function startDrag(): Promise<void> {
  if (!runningInTauri) return
  await invoke('start_drag')
}

export async function resizePanel(
  width: number,
  height: number,
  from: 'left' | 'right'
): Promise<void> {
  if (!runningInTauri) return
  await invoke('resize_panel', { width, height, from })
}

/** Fires whenever protection changes, from the UI, the hotkey or the tray. */
export function onProtectionChange(
  handler: (payload: ProtectionPayload) => void
): Promise<() => void> {
  if (!runningInTauri) return Promise.resolve(() => {})
  return listen<ProtectionPayload>('ghost://protection', (event) => handler(event.payload))
}
