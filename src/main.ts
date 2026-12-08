import './style.css'
import {
  askLastShot,
  captureAndAsk,
  copyAnswer,
  getSettings,
  hidePanel,
  onAssist,
  onDimToggle,
  onFocusQuestion,
  onProtectionChange,
  onResetTyping,
  onShortcutsToggle,
  onTypingToggle,
  protectionStatus,
  reloadEnv,
  runningInTauri,
  saveSettings,
  startDrag,
  resizePanel,
  type AssistEvent,
  type ProviderOption,
  type PublicSettings,
  type SettingsPatch
} from './tauri'

const $ = <T extends HTMLElement>(id: string): T => {
  const el = document.getElementById(id)
  if (!el) throw new Error(`#${id} missing`)
  return el as T
}

const panel = $<HTMLElement>('panel')
const state = $<HTMLElement>('state')
const answer = $<HTMLElement>('answer')
const question = $<HTMLInputElement>('question')
const askButton = $<HTMLButtonElement>('ask')
const copyButton = $<HTMLButtonElement>('copy')
const sendButton = $<HTMLButtonElement>('send')
const debugButton = $<HTMLButtonElement>('debug')
const hideButton = $<HTMLButtonElement>('hide')
const settingsButton = $<HTMLButtonElement>('settings-button')
const shortcutsButton = $<HTMLButtonElement>('shortcuts-button')
const answerView = $<HTMLElement>('view-answer')
const settingsView = $<HTMLElement>('view-settings')
const shortcutsView = $<HTMLElement>('view-shortcuts')
const keysList = $<HTMLElement>('keys')
const toastEl = $<HTMLElement>('toast')

const providerSelect = $<HTMLSelectElement>('provider')
const apiKeyInput = $<HTMLInputElement>('api-key')
const keyHint = $<HTMLElement>('key-hint')
const envHint = $<HTMLElement>('env-hint')
const modelInput = $<HTMLInputElement>('model')
const targetSelect = $<HTMLSelectElement>('target')
const captureHotkey = $<HTMLInputElement>('capture-hotkey')
const askHotkey = $<HTMLInputElement>('ask-hotkey')
const systemPrompt = $<HTMLTextAreaElement>('system-prompt')
const settingsPath = $<HTMLElement>('settings-path')
const envPath = $<HTMLElement>('env-path')
const reloadEnvButton = $<HTMLButtonElement>('reload-env')
const clearKeyButton = $<HTMLButtonElement>('clear-key')
const saveSettingsButton = $<HTMLButtonElement>('save-settings')

// ---------------------------------------------------------------------------
// The key table shown by Alt+H
// ---------------------------------------------------------------------------

/**
 * One source of truth for both binding display and documentation.
 *
 * Order matters: it is the order in the overlay, grouped by what the user is
 * trying to do rather than by modifier.
 */
const SHORTCUTS: Array<{ keys: string; what: string }> = [
  { keys: 'Alt + /', what: 'Show / hide this panel' },
  { keys: 'Ctrl + Shift + S', what: 'Capture the screen and ask' },
  { keys: 'Ctrl + Shift + D', what: 'Send the last capture to the AI' },
  { keys: 'Ctrl + Shift + E', what: 'Debug the code on screen' },
  { keys: 'Ctrl + Shift + T', what: 'Start / pause typing' },
  { keys: 'Ctrl + Shift + R', what: 'Reset the question box' },
  { keys: 'Alt + H', what: 'These shortcuts' },
  { keys: 'Alt + Z', what: 'Dim mode' },
  { keys: 'Ctrl + Shift + Q', what: 'Quit' },
  { keys: 'Ctrl + Shift + G', what: 'Hide (same as Alt + /)' },
  { keys: 'Ctrl + Shift + P', what: 'Toggle recording invisibility' },
  { keys: 'Ctrl + Space', what: 'Bring the panel back' }
]

function renderShortcuts(): void {
  keysList.replaceChildren(
    ...SHORTCUTS.flatMap((entry) => {
      const dt = document.createElement('dt')
      dt.textContent = entry.keys
      const dd = document.createElement('dd')
      dd.textContent = entry.what
      return [dt, dd]
    })
  )
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

let busy = false
let lastAnswer = ''
let clearKeyPending = false
let typingPaused = false
/** True once the backend has announced a stage for the current request. */
let stageSeen = false

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/** Render model output as plain text. No HTML is ever injected. */
function renderText(target: HTMLElement, text: string): void {
  target.replaceChildren()
  const p = document.createElement('p')
  p.className = 'answer-text'
  p.textContent = text
  target.append(p)
}

let toastTimer: number | undefined
function toast(message: string, tone: 'info' | 'error' = 'info'): void {
  toastEl.textContent = message
  toastEl.classList.remove('hidden')
  toastEl.classList.toggle('error', tone === 'error')
  window.clearTimeout(toastTimer)
  toastTimer = window.setTimeout(() => toastEl.classList.add('hidden'), 2400)
}

function setState(text: string, tone: 'idle' | 'working' | 'error' = 'idle'): void {
  state.textContent = text
  state.dataset['tone'] = tone
}

function setBusy(next: boolean): void {
  busy = next
  askButton.disabled = next
  askButton.textContent = next ? '…' : 'Go'
  question.disabled = next || typingPaused
  sendButton.disabled = next
  debugButton.disabled = next
}

// ---------------------------------------------------------------------------
// Capture → answer
// ---------------------------------------------------------------------------

async function startCapture(): Promise<void> {
  if (busy) return
  if (!runningInTauri) {
    toast('A browser tab cannot read your screen.', 'error')
    return
  }
  stageSeen = false
  setBusy(true)
  setState('Capturing…', 'working')
  try {
    await captureAndAsk(question.value.trim())
  } catch (error) {
    setBusy(false)
    setState(String(error), 'error')
    return
  }
  // The command returns as soon as the work is queued; the pipeline reports
  // back over `ghost://assist`. If that never arrives the panel must still be
  // usable, so the guard is released here and re-armed by the next stage event.
  if (!stageSeen) setBusy(false)
}

/** Ask about the pixels already captured, without taking a new screenshot. */
async function resend(mode: 'quick' | 'debug'): Promise<void> {
  if (busy) return
  if (!runningInTauri) {
    toast('Needs the desktop app.', 'error')
    return
  }
  stageSeen = false
  setBusy(true)
  setState(mode === 'debug' ? 'Debugging…' : 'Sending…', 'working')
  try {
    await askLastShot(mode)
  } catch (error) {
    setBusy(false)
    setState(String(error), 'error')
    return
  }
  if (!stageSeen) setBusy(false)
}

function handleAssist(event: AssistEvent): void {
  if (event.stage === 'capturing' || event.stage === 'thinking') stageSeen = true
  switch (event.stage) {
    case 'capturing':
      setBusy(true)
      setState('Capturing…', 'working')
      break
    case 'thinking':
      setState('Thinking…', 'working')
      break
    case 'done':
      setBusy(false)
      lastAnswer = event.text
      renderText(answer, event.text)
      copyButton.disabled = false
      setState('Done', 'idle')
      break
    case 'error':
      setBusy(false)
      setState('Could not answer', 'error')
      renderText(answer, event.error)
      copyButton.disabled = true
      break
  }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

type View = 'answer' | 'settings' | 'shortcuts'

function showView(which: View): void {
  answerView.classList.toggle('hidden', which !== 'answer')
  settingsView.classList.toggle('hidden', which !== 'settings')
  shortcutsView.classList.toggle('hidden', which !== 'shortcuts')
  settingsButton.classList.toggle('active', which === 'settings')
  shortcutsButton.classList.toggle('active', which === 'shortcuts')
  // Re-read on every open so a stale panel cannot show a key hint that no
  // longer matches what is on disk.
  if (which === 'settings') void loadSettings()
}

function currentView(): View {
  if (!settingsView.classList.contains('hidden')) return 'settings'
  if (!shortcutsView.classList.contains('hidden')) return 'shortcuts'
  return 'answer'
}

/** Open a view, or close it if it is already the one showing. */
function toggleView(which: View): void {
  showView(currentView() === which ? 'answer' : which)
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

function fillProviders(providers: ProviderOption[], selected: string): void {
  const wanted = providers.map((p) => p.id).join('|')
  if (providerSelect.dataset['built'] !== wanted) {
    providerSelect.replaceChildren(
      ...providers.map((provider) => {
        const option = document.createElement('option')
        option.value = provider.id
        option.textContent = provider.envHasKey
          ? `${provider.label} · .env`
          : provider.label
        return option
      })
    )
    providerSelect.dataset['built'] = wanted
  }
  if (providers.some((p) => p.id === selected)) providerSelect.value = selected
}

/** Where the key in force came from, phrased so the fix is obvious. */
function describeKey(settings: PublicSettings): string {
  const { configured, hint, source, envVariable, envFile } = settings.key
  if (source === 'env' && configured) {
    return `${envVariable || 'key'} from ${envFile || '.env'}`
  }
  if (configured) {
    return `Key ending ${hint} stored. Type a new one to replace it.`
  }
  const variable =
    settings.providers.find((p) => p.id === settings.provider)?.envKey || 'GROQ_API_KEY'
  const first = settings.envSearchPaths[0]
  return first
    ? `No key. Put ${variable}=… in ${first}`
    : `No key. Put ${variable}=… in .env`
}

function fillSettings(settings: PublicSettings): void {
  if (Array.isArray(settings.providers) && settings.providers.length) {
    fillProviders(settings.providers, settings.provider)
  }
  providerSelect.value = settings.provider
  modelInput.value = settings.model
  modelInput.placeholder = settings.defaultModel || 'model id'
  targetSelect.value = settings.captureTarget === 'window' ? 'window' : 'display'
  captureHotkey.value = settings.captureHotkey || 'CommandOrControl+Shift+S'
  askHotkey.value = settings.askHotkey || 'CommandOrControl+Shift+A'
  apiKeyInput.value = ''
  keyHint.textContent = describeKey(settings)
  keyHint.dataset['warn'] = String(!settings.key.configured)

  const overrides = settings.envOverrides ?? []
  const envValues = settings.envValues ?? { model: '', baseUrl: '', prompt: '' }
  if (overrides.includes('model') && envValues.model) {
    modelInput.placeholder = `.env: ${envValues.model}`
  }
  if (overrides.includes('systemPrompt') && envValues.prompt) {
    systemPrompt.placeholder = `.env: ${envValues.prompt}`
  }

  const envPaths = settings.envSearchPaths ?? []
  envPath.textContent = envPaths.length ? `env: ${envPaths[0]}` : ''

  const notes: string[] = []
  if (overrides.length) notes.push(`.env overrides ${overrides.join(', ')}`)
  envHint.textContent = notes.join(' · ')

  settingsPath.textContent = settings.settingsPath
  systemPrompt.value = settings.systemPrompt
  clearKeyPending = false
}

async function loadSettings(): Promise<void> {
  const settings = await getSettings()
  if (!settings) return
  fillSettings(settings)
}

async function save(): Promise<void> {
  saveSettingsButton.disabled = true
  try {
    const patch: SettingsPatch = {
      provider: providerSelect.value,
      model: modelInput.value.trim(),
      systemPrompt: systemPrompt.value,
      captureTarget: targetSelect.value === 'window' ? 'window' : 'display'
    }
    const key = apiKeyInput.value.trim()
    if (key) patch.apiKey = key
    if (clearKeyPending) patch.clearKey = true
    if (captureHotkey.value.trim()) patch.captureHotkey = captureHotkey.value.trim()
    if (askHotkey.value.trim()) patch.askHotkey = askHotkey.value.trim()

    const settings = await saveSettings(patch)
    fillSettings(settings)
    showView('answer')
    toast('Saved')
  } catch (error) {
    toast(String(error), 'error')
  } finally {
    saveSettingsButton.disabled = false
  }
}

// ---------------------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------------------

askButton.addEventListener('click', () => void startCapture())
question.addEventListener('keydown', (event) => {
  if (event.key === 'Enter') void startCapture()
})
hideButton.addEventListener('click', () => void hidePanel())
settingsButton.addEventListener('click', () => toggleView('settings'))
shortcutsButton.addEventListener('click', () => toggleView('shortcuts'))
sendButton.addEventListener('click', () => void resend('quick'))
debugButton.addEventListener('click', () => void resend('debug'))

copyButton.addEventListener('click', async () => {
  if (!lastAnswer) return
  try {
    await copyAnswer(lastAnswer)
    toast('Copied')
  } catch (error) {
    toast(String(error), 'error')
  }
})

reloadEnvButton.addEventListener('click', async () => {
  reloadEnvButton.disabled = true
  try {
    const settings = await reloadEnv()
    if (!settings) {
      toast('Needs the desktop app.', 'error')
      return
    }
    fillSettings(settings)
    toast(settings.key.configured ? 'Key loaded' : 'No key in .env', settings.key.configured ? 'info' : 'error')
  } catch (error) {
    toast(String(error), 'error')
  } finally {
    reloadEnvButton.disabled = false
  }
})

clearKeyButton.addEventListener('click', () => {
  clearKeyPending = true
  apiKeyInput.value = ''
  keyHint.textContent = 'Deleted on save.'
  keyHint.dataset['warn'] = 'true'
})

saveSettingsButton.addEventListener('click', () => void save())

// Window dragging from the header. Buttons inside the strip must not drag.
for (const handle of Array.from(document.querySelectorAll<HTMLElement>('[data-drag]'))) {
  handle.addEventListener('mousedown', (event) => {
    if (event.button !== 0) return
    if ((event.target as HTMLElement).closest('button')) return
    void startDrag()
  })
}

// Edge resizing: a frameless window has no OS handles.
const MIN_WIDTH = 260
const MIN_HEIGHT = 200
for (const handle of Array.from(document.querySelectorAll<HTMLElement>('[data-resize]'))) {
  const from = handle.dataset['resize'] === 'left' ? 'left' : 'right'
  handle.addEventListener('pointerdown', (event) => {
    if (!runningInTauri || event.button !== 0) return
    event.preventDefault()
    handle.setPointerCapture(event.pointerId)
    panel.classList.add('resizing')
    const startWidth = window.innerWidth
    const startHeight = window.innerHeight
    const startX = event.screenX
    const onMove = (move: PointerEvent) => {
      const dx = move.screenX - startX
      const width = from === 'left' ? startWidth - dx : startWidth + dx
      void resizePanel(
        Math.max(MIN_WIDTH, Math.round(width)),
        Math.max(MIN_HEIGHT, Math.round(startHeight)),
        from
      )
    }
    const onUp = () => {
      handle.removeEventListener('pointermove', onMove)
      handle.removeEventListener('pointerup', onUp)
      handle.removeEventListener('pointercancel', onUp)
      panel.classList.remove('resizing')
    }
    handle.addEventListener('pointermove', onMove)
    handle.addEventListener('pointerup', onUp)
    handle.addEventListener('pointercancel', onUp)
  })
}

// ---------------------------------------------------------------------------
// Hotkey reactions
// ---------------------------------------------------------------------------

/** Start / pause typing: disables the input rather than hiding the window. */
function toggleTyping(): void {
  typingPaused = !typingPaused
  question.disabled = typingPaused || busy
  if (!typingPaused) question.focus()
  setState(typingPaused ? 'Typing paused' : 'Ready')
}

function resetTyping(): void {
  question.value = ''
  typingPaused = false
  question.disabled = busy
  renderText(answer, '')
  answer.replaceChildren()
  const p = document.createElement('p')
  p.className = 'placeholder'
  p.textContent = 'Reset. Press Ctrl+Shift+S to capture.'
  answer.append(p)
  copyButton.disabled = true
  lastAnswer = ''
  setState('Ready')
}

function toggleDim(): void {
  panel.classList.toggle('dim')
}

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------

async function boot(): Promise<void> {
  renderShortcuts()

  const status = await protectionStatus()
  // The protection state is no longer a badge on screen; it is a tooltip on
  // the tray and the settings hint. The panel itself stays almost empty.
  if (!status.enabled && status.support) hideButton.title = status.support

  const settings = await getSettings()
  if (settings) fillSettings(settings)

  await onProtectionChange((payload) => {
    if (!payload.enabled && payload.support) hideButton.title = payload.support
  })
  await onAssist(handleAssist)
  await onFocusQuestion(() => {
    showView('answer')
    question.focus()
  })
  await onTypingToggle(toggleTyping)
  await onResetTyping(resetTyping)
  await onShortcutsToggle(() => toggleView('shortcuts'))
  await onDimToggle(toggleDim)

  if (!runningInTauri) setState('Browser preview')
  return Promise.resolve()
}

void boot().catch((error) => {
  setState(String(error), 'error')
})
