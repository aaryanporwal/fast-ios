// Click sounds from button-sounds by Josh Comeau (MIT):
// https://github.com/joshwcomeau/button-sounds
// The MP3s are served from public/sounds/ (copied from the package's assets/)
// instead of its default CDN, so the site makes no third-party requests.
//
// Quiet by design, as the package's README suggests: low volume, a mute
// button in the header that is remembered, and muted by default for anyone
// who asks for reduced motion. Nothing is downloaded while muted.
import { load, press, release, setPath, type SoundName } from 'button-sounds'

// One click for every button and link: hi75-soft, a soft keyboard switch.
const CLICK: SoundName = 'hi75-soft'
const ON: SoundName = 'guitar-toggle-on'
const OFF: SoundName = 'guitar-toggle-off'
const VOLUME = 0.3
const KEY = 'fast-ios:sound'

setPath(new URL('sounds/', document.baseURI).href)

const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches
function saved(): string | null {
  try { return localStorage.getItem(KEY) } catch { return null }
}
let muted = (saved() ?? (reduced ? 'off' : 'on')) === 'off'

const toggle = document.querySelector<HTMLButtonElement>('.sound')
const rate = () => 0.94 + Math.random() * 0.12

function play(variant: 'press' | 'release', name: SoundName) {
  ;(variant === 'press' ? press : release)(name, { volume: VOLUME, playbackRate: rate() })
}

let loaded = false
function preload() {
  if (loaded || muted) return
  loaded = true
  load(CLICK)
}

function clickable(target: EventTarget | null): Element | null {
  const el = (target as Element | null)?.closest?.('a[href], button')
  return el && el !== toggle ? el : null
}

// Pointer: press on down, release on up, like a real key.
document.addEventListener('pointerdown', (e) => {
  if (muted || e.button !== 0) return
  if (!clickable(e.target)) return
  play('press', CLICK)
  window.addEventListener('pointerup', () => play('release', CLICK), { once: true })
})

// Keyboard: Enter on links and buttons, Space on buttons.
document.addEventListener('keydown', (e) => {
  if (muted || e.repeat || (e.key !== 'Enter' && e.key !== ' ')) return
  const el = clickable(e.target)
  if (!el || (e.key === ' ' && el.tagName === 'A')) return
  play('press', CLICK)
  const up = (u: KeyboardEvent) => {
    if (u.key !== e.key) return
    window.removeEventListener('keyup', up)
    play('release', CLICK)
  }
  window.addEventListener('keyup', up)
})

function render() {
  if (!toggle) return
  toggle.setAttribute('aria-pressed', String(!muted))
  toggle.title = muted ? 'Sound off' : 'Sound on'
}

if (toggle) {
  render()
  toggle.hidden = false
  const warm = () => {
    load(ON)
    load(OFF)
  }
  toggle.addEventListener('pointerenter', warm, { once: true })
  toggle.addEventListener('focus', warm, { once: true })
  toggle.addEventListener('click', () => {
    muted = !muted
    try { localStorage.setItem(KEY, muted ? 'off' : 'on') } catch {}
    render()
    // The switch itself clicks, both ways, so muting has a last sound.
    play('press', muted ? OFF : ON)
    preload()
  })
}

// Fetch the click sound once the page is idle, so the first click plays.
const idle = window.requestIdleCallback ?? ((cb: () => void) => window.setTimeout(cb, 1500))
idle(preload)
