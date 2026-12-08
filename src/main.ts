import './style.css'
import {
  hidePanel,
  onProtectionChange,
  protectionStatus,
  resizePanel,
  runningInTauri,
  setCaptureProtection,
  setClickThrough,
  startDrag
} from './tauri'

const app = document.querySelector<HTMLDivElement>('#app')
if (!app) throw new Error('#app missing')

app.innerHTML = `
  <main class="panel" id="panel">
    <header class="bar" data-drag>
      <div class="brand">
        <span class="dot" id="dot" aria-hidden="true"></span>
        <span>Ghost Panel</span>
      </div>
      <div class="bar-actions">
        <button class="icon" id="hide" title="Hide until you press the summon hotkey">
          Hide
        </button>
        <button class="icon" id="click-through" title="Let clicks pass through to what is underneath">
          Pass-through
        </button>
      </div>
    </header>

    <section class="status">
      <p class="state" id="state">Checking…</p>
      <p class="support" id="support"></p>
    </section>

    <section class="controls">
      <button class="toggle" id="toggle" aria-pressed="false">
        <span class="toggle-track"><span class="toggle-thumb"></span></span>
        <span class="toggle-label" id="toggle-label">Invisible to recorders</span>
      </button>

      <ol class="notes">
        <li><b>Shift</b>+drag the left/right edge to resize.</li>
        <li>Close button hides the panel; quit from the tray icon.</li>
      </ol>

      <div class="hotkeys">
        <div><kbd>Ctrl</kbd><kbd>⇧</kbd><kbd>G</kbd> hide</div>
        <div><kbd>Ctrl</kbd><kbd>⇧</kbd><kbd>P</kbd> toggle</div>
        <div><kbd>Ctrl</kbd><kbd>⇧</kbd><kbd>Space</kbd> summon</div>
      </div>
    </section>

    <div class="resize left" data-resize="left" aria-hidden="true"></div>
    <div class="resize right" data-resize="right" aria-hidden="true"></div>
  </main>
`

const $ = <T extends HTMLElement>(id: string): T => {
  const el = document.getElementById(id)
  if (!el) throw new Error(`#${id} missing`)
  return el as T
}

const panel = $<HTMLElement>('panel')
const dot = $<HTMLElement>('dot')
const state = $<HTMLParagraphElement>('state')
const support = $<HTMLParagraphElement>('support')
const toggle = $<HTMLButtonElement>('toggle')
const toggleLabel = $<HTMLElement>('toggle-label')
const hideButton = $<HTMLButtonElement>('hide')
const clickThroughButton = $<HTMLButtonElement>('click-through')

let enabled = false
let busy = false

function render(): void {
  dot.classList.toggle('on', enabled)
  toggle.setAttribute('aria-pressed', String(enabled))
  toggle.classList.toggle('on', enabled)
  toggleLabel.textContent = enabled ? 'Hidden from recorders' : 'Visible to recorders'
  state.textContent = enabled
    ? 'Protection is ON — recorders should miss this window.'
    : 'Protection is OFF — this window will appear in recordings.'
  state.classList.toggle('on', enabled)
  hideButton.disabled = busy
  toggle.disabled = busy
}

async function apply(next: boolean): Promise<void> {
  if (busy) return
  busy = true
  render()
  try {
    enabled = await setCaptureProtection(next)
  } catch (error) {
    // Keep the previous state so the badge never claims a protection the
    // OS refused. The Rust side has already emitted the honest payload.
    reportError(error)
  } finally {
    busy = false
    render()
  }
}

function reportError(error: unknown): void {
  const message = error instanceof Error ? error.message : String(error)
  support.textContent = message
  support.classList.add('warn')
}

toggle.addEventListener('click', () => {
  void apply(!enabled)
})

hideButton.addEventListener('click', () => {
  void hidePanel()
})

let clickThroughOn = false
clickThroughButton.addEventListener('click', async () => {
  clickThroughOn = !clickThroughOn
  try {
    await setClickThrough(clickThroughOn)
    clickThroughButton.classList.toggle('active', clickThroughOn)
    clickThroughButton.textContent = clickThroughOn ? 'Pass-through ✓' : 'Pass-through'
    // Once clicks pass through, the only way back is the hotkey, so say so.
    if (clickThroughOn) {
      state.textContent = 'Click-through on. Use Ctrl+Shift+P or the tray to interact again.'
    } else {
      render()
    }
  } catch (error) {
    clickThroughOn = false
    reportError(error)
  }
})

// ---- window dragging -------------------------------------------------------
const dragHandles = Array.from(document.querySelectorAll<HTMLElement>('[data-drag]'))
for (const handle of dragHandles) {
  handle.addEventListener('mousedown', (event) => {
    if (event.button !== 0) return
    const target = event.target as HTMLElement
    // Let buttons inside the bar keep their own clicks.
    if (target.closest('button')) return
    void startDrag()
  })
}

// ---- edge resizing (frameless windows have no OS handles) ------------------
// Works in screen coordinates: the window is dragged/resized behind the
// webview, so `movementX` alone drifts. Tracking the pointer against the
// window's origin keeps the edge glued to the cursor.
const MIN_WIDTH = 260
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
    const startScreenX = event.screenX

    const onMove = (move: PointerEvent) => {
      const dx = move.screenX - startScreenX
      // Dragging the left edge left grows the window; the right edge mirrors it.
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

// ---- boot ------------------------------------------------------------------
async function boot(): Promise<void> {
  const status = await protectionStatus()
  enabled = status.enabled
  support.textContent = status.support
  support.classList.toggle('warn', Boolean(status.error))
  render()

  await onProtectionChange((payload) => {
    enabled = payload.enabled
    if (payload.error) reportError(payload.error)
    else support.textContent = payload.support
    support.classList.toggle('warn', Boolean(payload.error))
    render()
  })
}

void boot().catch(reportError)
render()
