/**
 * Typed wrapper over the Rust commands, kept in one place so the UI never
 * touches `invoke` strings. In a plain browser every call reports honestly
 * instead of pretending to work.
 */
import { invoke, isTauri } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

export const runningInTauri = isTauri()

export type ProtectionPayload = {
  enabled: boolean
  error: string | null
  support: string
}

export type AssistStage = 'capturing' | 'thinking' | 'done' | 'error'

export type AssistEvent = {
  stage: AssistStage
  text: string
  provider: string
  model: string
  error: string
  source: string
  width: number
  height: number
  bytes: number
  latencyMs: number
}

export type PublicSettings = {
  provider: string
  providerLabel: string
  model: string
  baseUrl: string
  systemPrompt: string
  key: { configured: boolean; hint: string }
  defaultModel: string
  settingsPath: string
  captureHotkey: string
  askHotkey: string
  captureTarget: 'display' | 'window'
  quickQuestion: string
}

export type SettingsPatch = {
  provider?: string
  apiKey?: string
  clearKey?: boolean
  model?: string
  baseUrl?: string
  systemPrompt?: string
  captureHotkey?: string
  askHotkey?: string
  captureTarget?: 'display' | 'window'
  quickQuestion?: string
}

function requireTauri(action: string): never {
  throw new Error(`${action} needs the desktop app; a browser tab cannot read your screen.`)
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
      support: 'Browser tab: every web page is captured, and a page cannot read your screen. Run the desktop app.',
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

/** Capture the screen silently and ask the model. Resolves when started. */
export async function captureAndAsk(question = ''): Promise<void> {
  if (!runningInTauri) requireTauri('Screen capture')
  await invoke('capture_and_ask', { question })
}

/** Attach an image from disk instead of the screen. */
export async function askAboutFile(): Promise<void> {
  if (!runningInTauri) requireTauri('Attaching an image')
  await invoke('ask_about_file')
}

export async function copyAnswer(text: string): Promise<void> {
  if (!runningInTauri) {
    await navigator.clipboard?.writeText(text)
    return
  }
  await invoke('copy_answer', { text })
}

export async function getSettings(): Promise<PublicSettings | null> {
  if (!runningInTauri) return null
  return invoke<PublicSettings>('get_settings')
}

export async function saveSettings(patch: SettingsPatch): Promise<PublicSettings> {
  if (!runningInTauri) requireTauri('Settings')
  return invoke<PublicSettings>('save_settings', { patch })
}

export async function listDisplays(): Promise<string[]> {
  if (!runningInTauri) return []
  try {
    return await invoke<string[]>('list_displays')
  } catch {
    return []
  }
}

export function onProtectionChange(
  handler: (payload: ProtectionPayload) => void
): Promise<() => void> {
  if (!runningInTauri) return Promise.resolve(() => {})
  return listen<ProtectionPayload>('ghost://protection', (event) => handler(event.payload))
}

export function onAssist(handler: (payload: AssistEvent) => void): Promise<() => void> {
  if (!runningInTauri) return Promise.resolve(() => {})
  return listen<AssistEvent>('ghost://assist', (event) => handler(event.payload))
}

/** Fired by the "ask" hotkey so the panel can focus the question field. */
export function onFocusQuestion(handler: () => void): Promise<() => void> {
  if (!runningInTauri) return Promise.resolve(() => {})
  return listen('ghost://focus-question', () => handler())
}
