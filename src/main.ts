import './style.css'
import {
  askAboutFile,
  captureAndAsk,
  copyAnswer,
  getSettings,
  hidePanel,
  onAssist,
  onFocusQuestion,
  onProtectionChange,
  protectionStatus,
  runningInTauri,
  reloadEnv,
  saveSettings,
  setCaptureProtection,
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
const dot = $<HTMLElement>('dot')
const state = $<HTMLElement>('state')
const meta = $<HTMLElement>('meta')
const answer = $<HTMLElement>('answer')
const question = $<HTMLInputElement>('question')
const askButton = $<HTMLButtonElement>('ask')
const copyButton = $<HTMLButtonElement>('copy')
const attachButton = $<HTMLButtonElement>('attach')
const protectButton = $<HTMLButtonElement>('protect')
const hideButton = $<HTMLButtonElement>('hide')
const settingsButton = $<HTMLButtonElement>('settings-button')
const answerView = $<HTMLElement>('view-answer')
const settingsView = $<HTMLElement>('view-settings')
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
// State
// ---------------------------------------------------------------------------

let protectedOn = false
let busy = false
let lastAnswer = ''
let clearKeyPending = false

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

/** "1.2 MB → 240 KB" so the user sees what left the machine. */
function formatUpload(bytes: number, width: number, height: number): string {
  const kb = Math.max(1, Math.round(bytes / 1024))
  return `${width}×${height} · ${kb} KB uploaded`
}

let toastTimer: number | undefined
function toast(message: string, tone: 'info' | 'error' = 'info'): void {
  toastEl.textContent = message
  toastEl.classList.remove('hidden')
  toastEl.classList.toggle('error', tone === 'error')
  window.clearTimeout(toastTimer)
  toastTimer = window.setTimeout(() => toastEl.classList.add('hidden'), 2600)
}

function setState(text: string, tone: 'idle' | 'working' | 'ok' | 'error' = 'idle'): void {
  state.textContent = text
  state.dataset['tone'] = tone
  dot.dataset['tone'] = tone
}

function setBusy(next: boolean): void {
  busy = next
  askButton.disabled = next
  askButton.textContent = next ? '…' : 'Ask'
  question.disabled = next
}

// ---------------------------------------------------------------------------
// Capture → answer
// ---------------------------------------------------------------------------

async function startCapture(): Promise<void> {
  if (busy) return
  if (!runningInTauri) {
    toast('A browser tab cannot read your screen. Run the desktop app.', 'error')
    return
  }
  setBusy(true)
  setState('Capturing screen…', 'working')
  meta.textContent = ''
  try {
    await captureAndAsk(question.value.trim())
  } catch (error) {
    setBusy(false)
    setState(String(error), 'error')
  }
}

function handleAssist(event: AssistEvent): void {
  switch (event.stage) {
    case 'capturing':
      setBusy(true)
      setState('Capturing screen…', 'working')
      meta.textContent = 'no popup, no sound'
      break
    case 'thinking':
      setState('Thinking…', 'working')
      meta.textContent = `${event.source} · ${formatUpload(event.bytes, event.width, event.height)}`
      break
    case 'done':
      setBusy(false)
      lastAnswer = event.text
      renderText(answer, event.text)
      copyButton.disabled = false
      setState('Answer ready', 'ok')
      meta.textContent = `${event.provider} · ${event.model} · ${(event.latencyMs / 1000).toFixed(1)} s · ${formatUpload(event.bytes, event.width, event.height)}`
      question.value = ''
      break
    case 'error':
      setBusy(false)
      setState('Could not answer', 'error')
      renderText(answer, event.error)
      meta.textContent = ''
      copyButton.disabled = true
      break
  }
}

// ---------------------------------------------------------------------------
// Protection (recording invisibility)
// ---------------------------------------------------------------------------

function renderProtection(enabled: boolean, support: string, error?: string | null): void {
  protectedOn = enabled
  dot.dataset['protected'] = String(enabled)
  protectButton.setAttribute('aria-pressed', String(enabled))
  protectButton.textContent = enabled ? 'Invisible ✓' : 'Invisible'
  protectButton.classList.toggle('on', enabled)
  protectButton.title = support
  if (error) {
    protectButton.title = `${support}\n\n${error}`
    meta.textContent = error
  }
}

async function toggleProtection(): Promise<void> {
  try {
    const next = await setCaptureProtection(!protectedOn)
    renderProtection(next, protectedOn ? 'off' : 'on')
  } catch (error) {
    // The backend keeps the previous state on failure, so mirror that.
    renderProtection(protectedOn, '', String(error))
    toast(String(error), 'error')
  }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

function showView(which: 'answer' | 'settings'): void {
  // Re-read on every open so a stale panel cannot show a key hint that no
  // longer matches what is on disk.

  answerView.classList.toggle('hidden', which !== 'answer')
  settingsView.classList.toggle('hidden', which !== 'settings')
  settingsButton.classList.toggle('active', which === 'settings')
  if (which === 'settings') void loadSettings()
}

/**
 * Rebuild the provider dropdown from the backend list.
 *
 * The backend is the only place that knows which providers exist and which
 * `.env` variable each one reads, so the markup stays empty and this fills it.
 */
function fillProviders(providers: ProviderOption[], selected: string): void {
  const wanted = providers.map((p) => p.id).join('|')
  if (providerSelect.dataset['built'] !== wanted) {
    providerSelect.replaceChildren(
      ...providers.map((provider) => {
        const option = document.createElement('option')
        option.value = provider.id
        // A provider whose key is already in .env needs no trip to settings,
        // so say so inline rather than making the user check.
        option.textContent = provider.envHasKey
          ? `${provider.label} — key in .env`
          : provider.label
        return option
      })
    )
    providerSelect.dataset['built'] = wanted
  }
  // A settings file naming a provider we dropped must not blank the control.
  if (providers.some((p) => p.id === selected)) providerSelect.value = selected
}

/** Where the key in force came from, phrased so the fix is obvious. */
function describeKey(settings: PublicSettings): string {
  const { configured, hint, source, envVariable, envFile } = settings.key
  if (source === 'env' && configured) {
    const where = envFile || '.env'
    return `Using ${envVariable || 'the API key'} from ${where}.`
  }
  if (configured) {
    return `A key ending in ${hint} is stored locally. Type a new one to replace it.`
  }
  const variable =
    settings.providers.find((p) => p.id === settings.provider)?.envKey || 'GROQ_API_KEY'
  const first = settings.envSearchPaths[0]
  return first
    ? `No key yet. Put ${variable}=... in ${first}, then press Reload.`
    : `No key yet. Put ${variable}=... in .env next to the app.`
}

function fillSettings(settings: PublicSettings): void {
  if (Array.isArray(settings.providers) && settings.providers.length) {
    fillProviders(settings.providers, settings.provider)
  }
  providerSelect.value = settings.provider
  modelInput.value = settings.model
  modelInput.placeholder = settings.defaultModel || 'model id'
  // Older settings files (or a partial backend response) must not blank the
  // fields, so fall back per-field rather than trusting the whole object.
  targetSelect.value = settings.captureTarget === 'window' ? 'window' : 'display'
  captureHotkey.value = settings.captureHotkey || 'CommandOrControl+Shift+S'
  askHotkey.value = settings.askHotkey || 'CommandOrControl+Shift+A'
  apiKeyInput.value = ''
  keyHint.textContent = describeKey(settings)
  keyHint.dataset['warn'] = String(!settings.key.configured)
  const overrides = settings.envOverrides ?? []
  const envValues = settings.envValues ?? { model: '', baseUrl: '', prompt: '' }
  if (overrides.includes('model') && envValues.model) {
    modelInput.placeholder = `overridden by .env: ${envValues.model}`
  }
  if (overrides.includes('systemPrompt') && envValues.prompt) {
    systemPrompt.placeholder = `overridden by .env: ${envValues.prompt}`
  }
  const envPaths = settings.envSearchPaths ?? []
  envPath.textContent = envPaths.length
    ? `API keys are read from ${envPaths[0]}`
    : 'API keys are read from .env next to the app'

  // Everything that qualifies the key, in one line, so the hint area does not
  // grow a row per fact.
  const notes: string[] = []
  if (overrides.length) {
    notes.push(
      `.env overrides ${overrides.join(', ')} — edit .env to change them, not this form.`
    )
  }
  if (envPaths.length > 1) notes.push(`Also checked: ${envPaths.slice(1).join(', ')}`)
  envHint.textContent = notes.join(' ')
  settingsPath.textContent = `Stored at ${settings.settingsPath}`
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
    // Build the patch without undefined values: `exactOptionalPropertyTypes`
    // distinguishes "absent" from "explicitly undefined", and the Rust side
    // treats absent as "leave unchanged".
    const patch: SettingsPatch = {
      provider: providerSelect.value,
      model: modelInput.value.trim(),
      systemPrompt: systemPrompt.value,
      captureTarget: targetSelect.value === 'window' ? 'window' : 'display',
      // Remembered so the hotkey can repeat the same question later.
      quickQuestion: question.value.trim()
    }
    const key = apiKeyInput.value.trim()
    if (key) patch.apiKey = key
    if (clearKeyPending) patch.clearKey = true
    if (captureHotkey.value.trim()) patch.captureHotkey = captureHotkey.value.trim()
    if (askHotkey.value.trim()) patch.askHotkey = askHotkey.value.trim()

    const settings = await saveSettings(patch)
    fillSettings(settings)
    captureHotkey.value = captureHotkey.value || 'CommandOrControl+Shift+S'
    askHotkey.value = askHotkey.value || 'CommandOrControl+Shift+A'
    showView('answer')
    toast('Settings saved')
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
settingsButton.addEventListener('click', () =>
  showView(answerView.classList.contains('hidden') ? 'answer' : 'settings')
)
protectButton.addEventListener('click', () => void toggleProtection())
reloadEnvButton.addEventListener('click', async () => {
  reloadEnvButton.disabled = true
  try {
    const settings = await reloadEnv()
    if (!settings) {
      toast('Only available in the desktop app', 'error')
      return
    }
    fillSettings(settings)
    toast(
      settings.key.configured ? 'Found a key in .env' : 'No key found in .env',
      settings.key.configured ? undefined : 'error'
    )
  } catch (error) {
    toast(String(error), 'error')
  } finally {
    reloadEnvButton.disabled = false
  }
})
attachButton.addEventListener('click', () => void askAboutFile())
copyButton.addEventListener('click', async () => {
  if (!lastAnswer) return
  try {
    await copyAnswer(lastAnswer)
    toast('Copied')
  } catch (error) {
    toast(String(error), 'error')
  }
})
clearKeyButton.addEventListener('click', () => {
  clearKeyPending = true
  apiKeyInput.value = ''
  keyHint.textContent = 'The stored key will be deleted when you save.'
  keyHint.dataset['warn'] = 'true'
})
saveSettingsButton.addEventListener('click', () => void save())

// Window dragging from the header
for (const handle of Array.from(document.querySelectorAll<HTMLElement>('[data-drag]'))) {
  handle.addEventListener('mousedown', (event) => {
    if (event.button !== 0) return
    if ((event.target as HTMLElement).closest('button')) return
    void startDrag()
  })
}

// Edge resizing (frameless windows have no OS handles)
const MIN_WIDTH = 300
const MIN_HEIGHT = 220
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
      void resizePanel(Math.max(MIN_WIDTH, Math.round(width)), Math.max(MIN_HEIGHT, Math.round(startHeight)), from)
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
// Boot
// ---------------------------------------------------------------------------

async function boot(): Promise<void> {
  const status = await protectionStatus()
  renderProtection(status.enabled, status.support, status.error)
  if (!status.enabled && status.support) meta.textContent = status.support

  const settings = await getSettings()
  if (settings) fillSettings(settings)

  await onProtectionChange((payload) => renderProtection(payload.enabled, payload.support, payload.error))
  await onAssist(handleAssist)
  await onFocusQuestion(() => {
    showView('answer')
    question.focus()
  })

  setState('Ready', 'idle')
  if (!runningInTauri) {
    setState('Browser preview — capture needs the desktop app', 'idle')
  }
  return Promise.resolve()
}

void boot().catch((error) => {
  setState(String(error), 'error')
})
