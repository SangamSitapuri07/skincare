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

export type AssistStage =
  | 'capturing'
  | 'thinking'
  | 'done'
  | 'error'
  /** One more frame added to the staging buffer. */
  | 'staged'
  /** A one-line message from Rust, not an answer. */
  | 'notice'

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
  /** How many screenshots are staged, on the `staged` stage. */
  count: number
}

export type ProviderOption = {
  id: string
  label: string
  defaultModel: string
  /** `.env` variable that supplies this provider's key. */
  envKey: string
  /** Whether that variable is set in a visible `.env` right now. */
  envHasKey: boolean
}

/** Where the key in force came from. The key itself never reaches the webview. */
export type KeySource = 'env' | 'settings' | 'missing'

export type PublicSettings = {
  provider: string
  providerLabel: string
  model: string
  baseUrl: string
  systemPrompt: string
  key: {
    configured: boolean
    hint: string
    source: KeySource | string
    envVariable: string
    envFile: string
  }
  providers: ProviderOption[]
  /** Field names (model, baseUrl, systemPrompt, apiKey) that .env overrides. */
  envOverrides: string[]
  /** The overriding values from .env, for display next to the stored ones. */
  envValues: { model: string; baseUrl: string; prompt: string }
  /** Every path searched for `.env`, in order, so the UI can show where to put it. */
  envSearchPaths: string[]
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

/** How the screenshot is turned into a prompt. */
export type AskMode = 'quick' | 'debug'

/** Capture the screen silently and ask the model. Resolves when started. */
export async function captureAndAsk(question = '', mode: AskMode = 'quick'): Promise<void> {
  if (!runningInTauri) requireTauri('Screen capture')
  await invoke('capture_and_ask', { question, mode })
}

/**
 * Ask about the screenshot that was captured last, without capturing again.
 *
 * This is what the Send and Debug hotkeys do: same pixels, different question.
 * Separated from `captureAndAsk` precisely so a second look cannot silently
 * send a different screen than the one the user meant.
 */
export async function askLastShot(mode: AskMode = 'quick'): Promise<void> {
  if (!runningInTauri) requireTauri('Sending a screenshot')
  await invoke('ask_last_shot', { mode })
}

/** Stage one more screenshot without asking yet. */
export async function captureStage(): Promise<void> {
  if (!runningInTauri) requireTauri('Screen capture')
  await invoke('capture_stage')
}

/** Send every staged screenshot as one request. */
export async function sendStaged(
  question = '',
  mode: AskMode = 'quick'
): Promise<void> {
  if (!runningInTauri) requireTauri('Sending screenshots')
  await invoke('send_staged_shots', { question, mode })
}

export type StagedPayload = { count: number; max: number }

export async function stagedCount(): Promise<StagedPayload> {
  if (!runningInTauri) return { count: 0, max: 3 }
  try {
    return await invoke<StagedPayload>('staged_count')
  } catch {
    return { count: 0, max: 3 }
  }
}

export async function clearStaged(): Promise<number> {
  if (!runningInTauri) return 0
  try {
    return await invoke<number>('clear_staged')
  } catch {
    return 0
  }
}

/**
 * Wait for the confirmation keypress, then type the last answer.
 *
 * Called twice: once to arm, once to fire. Cancelling is a separate command so
 * the user is never stuck waiting for a run they no longer want.
 */
export async function armTyper(): Promise<number> {
  if (!runningInTauri) requireTauri('Auto-typing')
  return invoke<number>('arm_typer')
}

export async function cancelTyper(): Promise<void> {
  if (!runningInTauri) return
  await invoke('cancel_typer')
}

/** Hide the panel. Used by the close button; the toggle hotkey is in Rust. */
export async function hidePanelNow(): Promise<void> {
  if (!runningInTauri) return
  await invoke('hide_panel')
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

/** Re-read `.env` without restarting. */
export async function reloadEnv(): Promise<PublicSettings | null> {
  if (!isTauri()) return null
  return invoke<PublicSettings>('reload_env')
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

/**
 * View-only hotkey events.
 *
 * Rust owns the key registrations; nothing about what these look like belongs
 * in Rust, so each one is just a notification the panel reacts to.
 */
export function onTypingToggle(handler: () => void): Promise<() => void> {
  if (!runningInTauri) return Promise.resolve(() => {})
  return listen('ghost://typing', () => handler())
}

export function onResetTyping(handler: () => void): Promise<() => void> {
  if (!runningInTauri) return Promise.resolve(() => {})
  return listen('ghost://reset-typing', () => handler())
}

export function onShortcutsToggle(handler: () => void): Promise<() => void> {
  if (!runningInTauri) return Promise.resolve(() => {})
  return listen('ghost://shortcuts', () => handler())
}

export function onDimToggle(handler: () => void): Promise<() => void> {
  if (!runningInTauri) return Promise.resolve(() => {})
  return listen('ghost://dim', () => handler())
}
