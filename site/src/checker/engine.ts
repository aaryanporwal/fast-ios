// Runs fios.wasm: fast-ios's own app reading and rules (crates/fios-wasm),
// compiled to WebAssembly by `cargo xtask wasm`. The calls are described in
// crates/fios-wasm/src/lib.rs.
import type { App } from './files.ts'

export interface Service {
  label: string
  description: string
  because?: string[]
}

export interface Category {
  name: string
  description: string
  on: Service[]
  off: Service[]
}

export interface Report {
  app: string
  off: number
  total: number
  categories: Category[]
}

/** What was read from an app: fios-core's AppFacts. */
export type Facts = Record<string, unknown>

interface Answer {
  need?: string[]
  report?: Report
  facts?: Facts
  error?: string
}

interface Exports {
  memory: WebAssembly.Memory
  input(length: number): number
  output_ptr(): number
  output_len(): number
  start(): void
  add_file(pathLength: number): void
  check(): void
  check_facts(): void
}

export interface Checker {
  check(app: App): Promise<{ report: Report; facts: Facts }>
  checkFacts(facts: Facts): Report
}

export function createChecker(instance: WebAssembly.Instance): Checker {
  const wasm = instance.exports as unknown as Exports
  const encode = (text: string) => new TextEncoder().encode(text)

  function give(...parts: Uint8Array[]) {
    let at = wasm.input(parts.reduce((sum, p) => sum + p.length, 0))
    // Look the memory up after input(): making room can move it.
    for (const part of parts) {
      new Uint8Array(wasm.memory.buffer, at, part.length).set(part)
      at += part.length
    }
  }
  function answer(): Answer {
    const bytes = new Uint8Array(wasm.memory.buffer, wasm.output_ptr(), wasm.output_len())
    const answer = JSON.parse(new TextDecoder().decode(bytes)) as Answer
    if (answer.error) throw new Error(answer.error)
    return answer
  }

  return {
    async check(app) {
      give(encode([app.name, ...app.files.keys()].join('\n')))
      wasm.start()
      for (;;) {
        wasm.check()
        const { need, report, facts } = answer()
        if (report && facts) return { report, facts }
        for (const path of need ?? []) {
          const name = encode(path)
          give(name, await app.files.get(path)!())
          wasm.add_file(name.length)
        }
      }
    },
    checkFacts(facts) {
      give(encode(JSON.stringify(facts)))
      wasm.check_facts()
      return answer().report!
    },
  }
}

let loading: Promise<Checker> | undefined

/** Downloads the checker the first time it is used. */
export function loadChecker(): Promise<Checker> {
  loading ??= (async () => {
    const response = await fetch(new URL('./fios.wasm', import.meta.url))
    if (!response.ok) throw new Error('The checker did not download. Try again.')
    const { instance } = await WebAssembly.instantiate(await response.arrayBuffer())
    return createChecker(instance)
  })()
  loading.catch(() => (loading = undefined))
  return loading
}
