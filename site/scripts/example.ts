// Writes what the page's "See Expo Go's result" button shows, from a real
// download (`npx expo-go download ios latest`):
//   node scripts/example.ts <the .tar.gz, or a .zip of an app> > src/checker/expo-go.json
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
