// "Try it on your app": drop a .app, see which simulator services fast-ios
// turns off for it and why the rest stay on. The work is in engine.ts (WASM)
// and files.ts; this draws it. Nothing is downloaded until it is used.
import { useEffect, useRef, useState } from 'react'
import { loadChecker, type Category, type Report } from './engine.ts'
import { appFromDrop, appFromFile, CheckError, type App } from './files.ts'

type State =
  | { is: 'idle' }
  | { is: 'working' }
  | { is: 'failed'; message: string }
  | { is: 'done'; report: Report }

export function Checker() {
  const [state, setState] = useState<State>({ is: 'idle' })
  const [over, setOver] = useState(false)
  const picker = useRef<HTMLInputElement>(null)
  const latest = useRef(0)

  async function run(work: () => Promise<Report>) {
    const turn = ++latest.current
    setState({ is: 'working' })
    let next: State
    try {
      next = { is: 'done', report: await work() }
    } catch (e) {
      const known = e instanceof CheckError || (e instanceof Error && e.message.includes('Info.plist'))
      if (!known) console.error(e)
      next = { is: 'failed', message: known ? (e as Error).message : 'The app could not be read. Try a .zip of it.' }
    }
    if (turn === latest.current) setState(next)
  }
  const checkApp = (app: Promise<App>) =>
    run(async () => {
      const [checker, files] = await Promise.all([loadChecker(), app])
      return (await checker.check(files)).report
    })
  const checkExample = () =>
    run(async () => {
      const [checker, facts] = await Promise.all([loadChecker(), import('./expo-go.json')])
      return checker.checkFacts(facts.default)
    })

  // A drop that misses the box must not make the browser open the file.
  useEffect(() => {
    const stop = (e: DragEvent) => e.preventDefault()
    window.addEventListener('dragover', stop)
    window.addEventListener('drop', stop)
    return () => {
      window.removeEventListener('dragover', stop)
      window.removeEventListener('drop', stop)
    }
  }, [])

  return (
    <>
      <div
        class={over ? 'drop over' : 'drop'}
        onDragOver={(e) => {
          e.preventDefault()
          setOver(true)
        }}
        onDragLeave={() => setOver(false)}
        onDrop={(e) => {
          e.preventDefault()
          setOver(false)
          if (e.dataTransfer) checkApp(appFromDrop(e.dataTransfer))
        }}
      >
        <p class="drop-title">Drop your .app here</p>
        <p>A simulator or device build, or a .zip or .ipa of it.</p>
        <div class="drop-actions">
          <button class="copy" type="button" onClick={() => picker.current?.click()}>
            Choose a file
          </button>
          <button class="btn" type="button" onClick={checkExample}>
            See Expo Go's result
          </button>
        </div>
        <input
          ref={picker}
          type="file"
          accept=".app,.zip,.ipa,.gz,.tgz,.tar"
          aria-label="Your app: a .zip or .ipa"
          hidden
          onChange={(e) => {
            const file = e.currentTarget.files?.[0]
            e.currentTarget.value = ''
            if (file) checkApp(appFromFile(file))
          }}
        />
      </div>
      <div aria-live="polite">
        {state.is === 'working' && <p class="check-status">Checking…</p>}
        {state.is === 'failed' && <p class="check-status">{state.message}</p>}
        {state.is === 'done' && <Result report={state.report} />}
      </div>
    </>
  )
}

function Result({ report }: { report: Report }) {
  const on = report.categories.filter((c) => c.on.length)
  const off = report.categories.filter((c) => c.off.length)
  return (
    <div class="result">
      <p class="result-n">
        <b>{report.off}</b> of {report.total} services off for {report.app}
      </p>
      <div class="result-cols">
        <div>
          <h3>Turned off</h3>
          {off.map((c) => (
            <Group category={c} services={c.off} key={c.name} />
          ))}
        </div>
        <div>
          <h3>Stays on, and why</h3>
          {on.length ? (
            on.map((c) => <Group category={c} services={c.on} key={c.name} />)
          ) : (
            <p class="fine">Nothing: this app asks for none of them.</p>
          )}
        </div>
      </div>
      <p class="fine">
        When the app calls a service that is off, fast-ios can turn it back on within seconds. The same list in
        Terminal:{' '}
        <code>fast-ios profile {/^[\w.-]+$/.test(report.app) ? report.app : `"${report.app}"`}</code>
      </p>
    </div>
  )
}

function Group({ category, services }: { category: Category; services: Category['on'] }) {
  const because = [...new Set(services.flatMap((s) => s.because ?? []))]
  return (
    <details class="group">
      <summary>
        <span>{category.name}</span>
        <span class="count">{services.length}</span>
        {because.length > 0 && (
          <span class="why">
            {because.slice(0, 2).join(', ')}
            {because.length > 2 && ` and ${because.length - 2} more`}
          </span>
        )}
      </summary>
      <ul>
        {services.map((s) => (
          <li key={s.label}>
            {s.description} <code>{s.label}</code>
            {s.because && <span class="why">{s.because.join(', ')}</span>}
          </li>
        ))}
      </ul>
    </details>
  )
}
