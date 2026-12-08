import './style.css'
import {
  accessSignIn,
  accessSignOut,
  accessStatus,
  armTyper,
  cancelTyper,
  captureAndAsk,
  captureStage,
  clearStaged,
  sendStaged,
  stagedCount,
  copyAnswer,
  hidePanel,
  onAssist,
  onDimToggle,
  onFocusQuestion,
  onProtectionChange,
  onResetTyping,
  onShortcutsToggle,
  onTypingToggle,
  protectionStatus,
  runningInTauri,
  startDrag,
  resizePanel,
  type AccessView,
  type AssistEvent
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
const typeButton = $<HTMLButtonElement>('type')
const stopButton = $<HTMLButtonElement>('stop')
const stageRow = $<HTMLElement>('stage-row')
const stageCount = $<HTMLElement>('stage-count')
const stageClear = $<HTMLButtonElement>('stage-clear')
const addButton = $<HTMLButtonElement>('add')
const hideButton = $<HTMLButtonElement>('hide')
const signoutButton = $<HTMLButtonElement>('signout-button')
const shortcutsButton = $<HTMLButtonElement>('shortcuts-button')
const answerView = $<HTMLElement>('view-answer')
const shortcutsView = $<HTMLElement>('view-shortcuts')
const keysList = $<HTMLElement>('keys')
const toastEl = $<HTMLElement>('toast')

const loginView = $<HTMLElement>('view-login')
const loginHint = $<HTMLElement>('login-hint')
const loginCode = $<HTMLInputElement>('login-code')
const loginPass = $<HTMLInputElement>('login-pass')
const loginGo = $<HTMLButtonElement>('login-go')
const loginError = $<HTMLElement>('login-error')
const loginQuota = $<HTMLElement>('login-quota')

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
  { keys: 'Alt + 1', what: 'Mode: quick screen read' },
  { keys: 'Alt + 2', what: 'Mode: debug the code on screen' },
  { keys: 'Alt + 3', what: 'Mode: explain it to me (learning)' },
  { keys: 'Alt + 4', what: 'Mode: translate what is on screen' },
  { keys: 'Ctrl + Shift + D', what: 'Send the staged screenshots to the AI' },
  { keys: 'Ctrl + Shift + E', what: 'Debug the code on screen' },
  { keys: 'Ctrl + Shift + M', what: 'Stage another screenshot (up to 3)' },
  { keys: 'Alt + C', what: 'Pause / resume typing mid-answer' },
  { keys: 'Alt + K', what: 'Arm typing — each key you press types one character' },
  { keys: 'Alt + N', what: 'Hide the panel from taskbar and Alt-Tab' },
  { keys: 'Ctrl + Shift + X', what: 'Stop typing / leave auto-typer' },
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

/** Repaint the "n of 3 staged" row, hiding it when nothing is staged. */
async function refreshStaged(): Promise<void> {
  // A backend that predates staging (or a test double) returns nothing; treat
  // that as "nothing staged" rather than throwing inside a render path.
  const payload = (await stagedCount()) ?? { count: 0, max: 3 }
  const count = payload.count ?? 0
  const max = payload.max ?? 3
  stageRow.classList.toggle('hidden', count === 0)
  stageCount.textContent =
    count === 1 ? '1 screenshot staged' : `${count} of ${max} screenshots staged`
  sendButton.disabled = busy || count === 0
}

function setBusy(next: boolean): void {
  busy = next
  askButton.disabled = next
  askButton.textContent = next ? '…' : 'Go'
  question.disabled = next || typingPaused
  debugButton.disabled = next
  typeButton.disabled = next
  // Send is driven by what is staged; re-evaluate rather than force it.
  void refreshStaged()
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
  // back over `panel://assist`. If that never arrives the panel must still be
  // usable, so the guard is released here and re-armed by the next stage event.
  if (!stageSeen) setBusy(false)
}

/** Capture another frame into the staging buffer, without asking yet. */
async function stageOne(): Promise<void> {
  if (busy) return
  if (!runningInTauri) {
    toast('Needs the desktop app.', 'error')
    return
  }
  setBusy(true)
  setState('Capturing…', 'working')
  try {
    await captureStage()
  } catch (error) {
    setBusy(false)
    setState(String(error), 'error')
  }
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
    await sendStaged('', mode)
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
    case 'staged':
      setBusy(false)
      setState('Staged', 'idle')
      void refreshStaged()
      toast(`Screenshot ${event.count} staged`)
      break
    case 'notice':
      setBusy(false)
      setState(event.text || 'Ready', 'idle')
      break
    case 'done':
      setBusy(false)
      lastAnswer = event.text
      renderText(answer, event.text)
      copyButton.disabled = false
      typeButton.disabled = false
      setState('Done', 'idle')
      void refreshStaged()
      break
    case 'error':
      setBusy(false)
      setState('Could not answer', 'error')
      renderText(answer, event.error)
      copyButton.disabled = true
      void refreshStaged()
      break
  }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/**
 * The panel has two views: the answer, and the Alt+H shortcut list.
 *
 * There is deliberately no settings screen. Everything the app reads lives in
 * `.env`, which is edited by hand, so there is nothing for a form to write and
 * no way for the panel to show a value that differs from what a request uses.
 */
type View = 'answer' | 'shortcuts' | 'login'

function showView(which: View): void {
  answerView.classList.toggle('hidden', which !== 'answer')
  shortcutsView.classList.toggle('hidden', which !== 'shortcuts')
  loginView.classList.toggle('hidden', which !== 'login')
  shortcutsButton.classList.toggle('active', which === 'shortcuts')
}

function currentView(): View {
  if (!loginView.classList.contains('hidden')) return 'login'
  if (!shortcutsView.classList.contains('hidden')) return 'shortcuts'
  return 'answer'
}

/** Open a view, or close it if it is already the one showing. */
function toggleView(which: View): void {
  showView(currentView() === which ? 'answer' : which)
}

// ---------------------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------------------

askButton.addEventListener('click', () => void startCapture())
question.addEventListener('keydown', (event) => {
  if (event.key === 'Enter') void startCapture()
})
hideButton.addEventListener('click', () => void hidePanel())
shortcutsButton.addEventListener('click', () => toggleView('shortcuts'))
sendButton.addEventListener('click', () => void resend('quick'))
addButton.addEventListener('click', () => void stageOne())
typeButton.addEventListener('click', () => void toggleTyper())
stopButton.addEventListener('click', () => void stopTyper())
stageClear.addEventListener('click', async () => {
  await clearStaged()
  await refreshStaged()
  toast('Staged screenshots cleared')
})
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

/** Reflect typer state on the panel: border, labels, and the Stop button. */
function setArmed(armed: boolean, chars = 0): void {
  panel.classList.toggle('armed', armed)
  stopButton.classList.toggle('hidden', !armed)
  // Armed is not a second thing to press: the next keypress is the trigger, so
  // the button says what will happen rather than inviting another click.
  typeButton.textContent = armed ? 'Armed…' : 'Type'
  typeButton.title = armed
    ? 'Press a key for each character (Stop to cancel)'
    : 'Type the answer one character per keypress (Alt+K)'
  if (armed) setState(`Armed: ${chars} chars`, 'idle')
}

async function toggleTyper(): Promise<void> {
  if (!runningInTauri) {
    toast('Needs the desktop app.', 'error')
    return
  }
  try {
    const wasArmed = panel.classList.contains('armed')
    if (wasArmed) {
      // Clicking the button again is a cancel, not a second trigger: the
      // trigger is the keypress in the target window.
      await cancelTyper()
      setArmed(false)
      setState('Typing cancelled', 'idle')
      return
    }
    const chars = await armTyper()
    setArmed(true, chars)
    toast('Armed — each key you press types one character')
  } catch (error) {
    setArmed(false)
    setState(String(error), 'error')
  }
}

/** Leave auto-typer mode without typing anything. */
async function stopTyper(): Promise<void> {
  try {
    await cancelTyper()
    setArmed(false)
    setState('Typing cancelled', 'idle')
    toast('Auto-typer off')
  } catch (error) {
    toast(String(error), 'error')
  }
}

// ---------------------------------------------------------------------------
// Access
// ---------------------------------------------------------------------------

/**
 * Apply the server's verdict to the UI.
 *
 * The whole panel is gated on this, not just the ask button: an install with no
 * grant should not be able to stage screenshots either, because every one of
 * them would be captured and then refused at the network call.
 */
function applyAccess(view: AccessView): void {
  if (!view.allowed) {
    // Only two reasons mean the sign-in card is the honest answer. For
    // `offline` the session on disk is untouched, so replacing the whole panel
    // with a password prompt would be a lie that costs the person a re-login
    // every time their wifi hiccups.
    if (view.reason !== 'offline') showView('login')
    loginHint.textContent = view.signed_in
      ? 'Signed in, but there is nothing left to use today.'
      : 'Enter the code and password you were given.'
    loginError.textContent = view.message
    loginCode.disabled = false
    loginPass.disabled = false
    loginGo.disabled = false
    // The quota line only makes sense for someone who is signed in but out of
    // budget; a revoked install gets the plain message instead.
    loginQuota.textContent =
      view.signed_in && view.token_limit > 0
        ? `Today: ${view.used_today.toLocaleString()} of ${view.token_limit.toLocaleString()} tokens used.`
        : ''
    askButton.disabled = true
    return
  }

  showView('answer')
  askButton.disabled = false
  loginError.textContent = ''
  loginQuota.textContent = ''
  setState(`${view.remaining_tokens.toLocaleString()} tokens left today`, 'idle')
}

async function refreshAccess(): Promise<AccessView> {
  const view = await accessStatus()
  applyAccess(view)
  return view
}

async function signIn(): Promise<void> {
  const code = loginCode.value.trim()
  const password = loginPass.value
  if (!code || !password) {
    loginError.textContent = 'Enter both the code and the password.'
    return
  }

  loginError.textContent = ''
  loginGo.disabled = true
  loginCode.disabled = true
  loginPass.disabled = true
  setState('Checking...')

  try {
    const view = await accessSignIn(code, password)
    loginPass.value = ''
    applyAccess(view)
    if (!view.allowed) {
      loginError.textContent = view.message
      return
    }
    toast(`Signed in as ${view.display_name || view.code}`)
    void refreshStaged()
  } catch (error) {
    loginError.textContent = String(error)
  } finally {
    loginGo.disabled = false
    loginCode.disabled = false
    loginPass.disabled = false
  }
}

signoutButton.addEventListener('click', () => void signOut())

async function signOut(): Promise<void> {
  try {
    const view = await accessSignOut()
    loginCode.value = ''
    loginPass.value = ''
    applyAccess(view)
    toast('Signed out of this install')
  } catch (error) {
    toast(String(error), 'error')
  }
}

loginGo.addEventListener('click', () => void signIn())
loginPass.addEventListener('keydown', (event) => {
  if (event.key === 'Enter') void signIn()
})
loginCode.addEventListener('keydown', (event) => {
  if (event.key === 'Enter') loginPass.focus()
})
// Codes are eight digits; keeping the field numeric avoids a stray letter that
// would fail as "wrong code" with no hint why.
loginCode.addEventListener('input', () => {
  loginCode.value = loginCode.value.replace(/[^0-9]/g, '').slice(0, 8)
})

async function boot(): Promise<void> {
  renderShortcuts()

  // Access comes first: nothing else on the panel is meaningful without it, and
  // a revoked install should see the reason before it sees a button.
  try {
    await refreshAccess()
  } catch (error) {
    loginError.textContent = String(error)
    showView('login')
  }

  const status = await protectionStatus()
  // The protection state is no longer a badge on screen; it is a tooltip on
  // the tray and on the hide button. The panel itself stays almost empty.
  if (!status.enabled && status.support) hideButton.title = status.support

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

  void refreshStaged()
  if (!runningInTauri) setState('Browser preview')
  return Promise.resolve()
}

void boot().catch((error) => {
  setState(String(error), 'error')
})
