import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { cpSync, mkdtempSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, it } from 'node:test'
import { createChecker, type Report } from './engine.ts'
import { appFromFile, pickApp, type Read } from './files.ts'

const fixtures = new URL('../../../tests/fixtures/', import.meta.url).pathname
const wasm = await WebAssembly.compile(readFileSync(new URL('./fios.wasm', import.meta.url)))
const checker = createChecker(await WebAssembly.instantiate(wasm))
const file = (path: string, name: string) => new File([readFileSync(path)], name)
const on = (r: Report) => r.categories.flatMap((c) => c.on.map((s) => s.label))
const listing = (...paths: string[]) => new Map<string, Read>(paths.map((p) => [p, async () => new Uint8Array()]))

/** Archives of the Sample.app fixture, made by the system's own tools. */
function archives() {
  const dir = mkdtempSync(join(tmpdir(), 'fios-checker-'))
  cpSync(join(fixtures, 'Sample.app'), join(dir, 'Payload/Sample.app'), { recursive: true })
  const run = (cwd: string, tool: string, ...args: string[]) =>
    execFileSync(tool, args, { cwd: join(dir, cwd), env: { ...process.env, COPYFILE_DISABLE: '1' } })
  run('.', 'zip', '-qr', join(dir, 'a.zip'), 'Payload')
  run('.', 'zip', '-qr0', join(dir, 'stored.ipa'), 'Payload')
  run('Payload/Sample.app', 'tar', '-czf', join(dir, 'Sample.tar.gz'), '.')
  run('Payload/Sample.app', 'tar', '-cf', join(dir, 'Sample.tar'), '.')
  return dir
}

describe('the app checker', () => {
  it('reads an app from a zip, an ipa and a tar of its contents', async () => {
    const dir = archives()
    for (const name of ['a.zip', 'stored.ipa', 'Sample.tar.gz', 'Sample.tar']) {
      const app = await appFromFile(file(join(dir, name), name))
      assert.equal(app.name, 'Sample.app', name)
      const { report, facts } = await checker.check(app)
      assert.equal(facts.bundleIdentifier, 'dev.fastios.sample')
      for (const label of ['com.apple.assetsd', 'com.apple.contactsd', 'com.apple.apsd', 'com.apple.chronod']) {
        assert.ok(on(report).includes(label), `${name}: ${label}`)
      }
      assert.equal(report.off + on(report).length, report.total)
      assert.deepEqual(checker.checkFacts(facts), report)
    }
  })

  it('picks the outer app, and says what is wrong otherwise', async () => {
    const nested = listing('Payload/A.app/Info.plist', 'Payload/A.app/Watch/B.app/Info.plist', '__MACOSX/A.app/Info.plist')
    assert.equal(pickApp(nested, 'a.ipa').name, 'A.app')
    assert.equal(pickApp(listing('Expo-Go/Info.plist'), 'Expo-Go').name, 'Expo-Go.app')
    assert.throws(() => pickApp(listing('A.app/Info.plist', 'B.app/Info.plist'), 'x.zip'), /2 apps in it \(A\.app, B\.app\)/)
    assert.throws(() => pickApp(listing('M.app/Contents/Info.plist'), 'M.app'), /is a Mac app/)
    assert.throws(() => pickApp(listing('readme.txt'), 'x.zip'), /No iOS \.app/)
    await assert.rejects(appFromFile(new File(['hello'], 'notes.txt')), /is not an app/)
    await assert.rejects(checker.check(pickApp(listing('Bad.app/Info.plist'), 'x')), /Bad\.app has no readable Info\.plist/)
  })
})

describe("the page's Expo Go example", () => {
  it('is the build the page links to, and gives what `fast-ios profile` gives for it', () => {
    const facts = JSON.parse(readFileSync(new URL('./expo-go.json', import.meta.url), 'utf8'))
    const page = readFileSync(new URL('../../index.html', import.meta.url), 'utf8')
    assert.ok(page.includes(`/${facts.appPath.replace(/\.app$/, '')}.tar.gz"`))
    const report = checker.checkFacts(facts)
    // Counted by fast-ios 1.1.1 on the app itself, on a Mac. Update it when the rules change.
    assert.deepEqual([report.off, report.total], [141, 173])
  })
})
