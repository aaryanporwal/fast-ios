// Writes what the page's "See VLC's result" button shows, from the
// download the page links to:
//   node scripts/example.ts <VLC-iOS.ipa> > src/checker/vlc.json
import { openAsBlob, readFileSync } from 'node:fs'
import { basename } from 'node:path'
import { createChecker } from '../src/checker/engine.ts'
import { appFromFile } from '../src/checker/files.ts'

const path = process.argv[2]
const wasm = await WebAssembly.compile(readFileSync(new URL('../src/checker/fios.wasm', import.meta.url)))
const checker = createChecker(await WebAssembly.instantiate(wasm))
const app = await appFromFile(new File([await openAsBlob(path)], basename(path)))
const { report, facts } = await checker.check(app)
console.log(JSON.stringify(facts, null, 2))
console.error(`${report.app}: ${report.off} of ${report.total} off`)
