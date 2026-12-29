// Finds the .app in what a visitor drops: the .app itself, a folder with one
// in it, or a .zip, .ipa or .tar.gz. File contents are read only when asked
// for, so a big app costs no more than its binaries.

export type Read = () => Promise<Uint8Array>

export interface App {
  /** "MyApp.app" */
  name: string
  /** By path inside the app. */
  files: Map<string, Read>
}

type Files = Map<string, Read>

/** An error whose message is meant for the visitor. */
export class CheckError extends Error {}

const bytes = async (blob: Blob) => new Uint8Array(await blob.arrayBuffer())

// MARK: - Finding the app

/** The outermost .app among `files`; `source` is what was dropped. */
export function pickApp(files: Files, source: string): App {
  const roots = new Set<string>()
  let mac = false
  for (const path of files.keys()) {
    if (path.startsWith('__MACOSX/')) continue
    const root = /^((?:.*?\/)?[^/]+\.app)\/(.+)$/.exec(path)
    if (root?.[2] === 'Info.plist') roots.add(root[1])
    if (root?.[2] === 'Contents/Info.plist') mac = true
  }
  const inside = (root: string) => {
    const app: Files = new Map()
    for (const [path, read] of files) if (path.startsWith(root)) app.set(path.slice(root.length), read)
    return app
  }
  if (roots.size === 1) {
    const [root] = roots
    return { name: root.split('/').pop()!, files: inside(`${root}/`) }
  }
  if (roots.size > 1) {
    const names = [...roots].map((r) => r.split('/').pop()).slice(0, 4).join(', ')
    throw new CheckError(`${source} has ${roots.size} apps in it (${names}). Drop one .app.`)
  }
  if (mac) throw new CheckError(`${source} is a Mac app. Drop an iOS app.`)
  // The app's contents without a .app folder around them, which is how
  // some archives come (Expo Go's, for one), or such an archive unpacked.
  const name = `${source.replace(/\.(zip|ipa|tgz|tar\.gz|tar)$/i, '')}.app`
  if (files.has('Info.plist')) return { name, files }
  if (files.has(`${source}/Info.plist`)) return { name, files: inside(`${source}/`) }
  throw new CheckError(`No iOS .app in ${source}. Drop the built .app, or a .zip or .ipa of it.`)
}

// MARK: - Dropped folders

/** Folders with nothing to look at: build caches, dependencies. */
const SKIPPED = new Set(['Index.noindex', 'Intermediates.noindex', 'SourcePackages', 'node_modules', 'Pods'])

/** Whether to look into this folder. In an app, only these hold what the rules read. */
function worthReading(path: string): boolean {
  const name = path.split('/').pop()!
  const app = /(?:^|\/)[^/]+\.app\/(.+)$/.exec(path)
  if (app) return /^(Contents|(Frameworks|PlugIns)(\/[^/]+)?)$/.test(app[1])
  return !name.startsWith('.') && !SKIPPED.has(name) && !/\.(bundle|dSYM|xcodeproj|xcworkspace)$/.test(name)
}

async function walk(entry: FileSystemEntry, path: string, out: Files): Promise<void> {
  if (entry.isFile) {
    const file = entry as FileSystemFileEntry
    out.set(path, async () => bytes(await new Promise<File>((ok, no) => file.file(ok, no))))
    return
  }
  const reader = (entry as FileSystemDirectoryEntry).createReader()
  for (;;) {
    // Browsers hand out a folder in batches; an empty one is the end.
    const batch = await new Promise<FileSystemEntry[]>((ok, no) => reader.readEntries(ok, no))
    if (!batch.length) return
    for (const child of batch) {
      const childPath = `${path}/${child.name}`
      if (child.isFile || worthReading(childPath)) await walk(child, childPath, out)
    }
  }
}

/** Call it in the drop event itself: the browser empties `data` right after. */
export function appFromDrop(data: DataTransfer): Promise<App> {
  const items = [...data.items].filter((i) => i.kind === 'file')
  const entry = items[0]?.webkitGetAsEntry()
  const file = data.files[0]
  return (async () => {
    if (items.length > 1) throw new CheckError('Drop one app at a time.')
    if (entry?.isDirectory) {
      const files: Files = new Map()
      await walk(entry, entry.name, files)
      return pickApp(files, entry.name)
    }
    if (!file) throw new CheckError('Drop a .app, or a .zip or .ipa of it.')
    return appFromFile(file)
  })()
}

// MARK: - Archives

export async function appFromFile(file: File): Promise<App> {
  const head = await file
    .slice(0, 512)
    .arrayBuffer()
    .then((b) => new Uint8Array(b))
    .catch(() => null)
  if (!head) throw new CheckError(`This browser can't open ${file.name} as a folder. Compress it in Finder and drop the .zip.`)
  if (head[0] === 0x50 && head[1] === 0x4b) return pickApp(await unzip(file), file.name)
  if (head[0] === 0x1f && head[1] === 0x8b) {
    const tar = await new Response(file.stream().pipeThrough(new DecompressionStream('gzip'))).blob()
    return pickApp(await untar(tar), file.name)
  }
  // Safari unpacks a downloaded .tar.gz to a .tar.
  if (isTar(head)) return pickApp(await untar(file), file.name)
  throw new CheckError(`${file.name} is not an app. Drop the built .app, or a .zip or .ipa of it.`)
}

const isTar = (header: Uint8Array) => new TextDecoder().decode(header.subarray(257, 262)) === 'ustar'
const view = (b: Uint8Array) => new DataView(b.buffer, b.byteOffset, b.byteLength)

export async function unzip(zip: Blob): Promise<Files> {
  const broken = () => new CheckError('This zip could not be read. Compress the .app in Finder and try again.')
  // The list of files is at the end, after a comment of up to 64 KB.
  const tailAt = Math.max(0, zip.size - 65557)
  const tail = await bytes(zip.slice(tailAt))
  let end = tail.length - 22
  while (end >= 0 && view(tail).getUint32(end, true) !== 0x06054b50) end--
  if (end < 0) throw broken()
  const size = view(tail).getUint32(end + 12, true)
  const offset = view(tail).getUint32(end + 16, true)
  if (offset + size > zip.size) throw broken()
  const list = await bytes(zip.slice(offset, offset + size))

  const files: Files = new Map()
  for (let at = 0; at + 46 <= list.length; ) {
    const v = view(list)
    if (v.getUint32(at, true) !== 0x02014b50) throw broken()
    const method = v.getUint16(at + 10, true)
    const packed = v.getUint32(at + 20, true)
    const nameEnd = at + 46 + v.getUint16(at + 28, true)
    const header = v.getUint32(at + 42, true)
    const path = new TextDecoder().decode(list.subarray(at + 46, nameEnd)).replace(/^(\.\/)+/, '')
    at = nameEnd + v.getUint16(at + 30, true) + v.getUint16(at + 32, true)
    if (path.endsWith('/')) continue
    files.set(path, async () => {
      const local = view(await bytes(zip.slice(header, header + 30)))
      if (local.byteLength < 30) throw broken()
      const start = header + 30 + local.getUint16(26, true) + local.getUint16(28, true)
      const data = zip.slice(start, start + packed)
      if (method === 0) return bytes(data)
      if (method !== 8) throw broken()
      return new Uint8Array(
        await new Response(data.stream().pipeThrough(new DecompressionStream('deflate-raw'))).arrayBuffer(),
      )
    })
  }
  return files
}

export async function untar(tar: Blob): Promise<Files> {
  const text = (b: Uint8Array) => new TextDecoder().decode(b).split('\0')[0]
  const files: Files = new Map()
  let longName = ''
  for (let at = 0; at + 512 <= tar.size; ) {
    const header = await bytes(tar.slice(at, at + 512))
    if (!header[0]) break
    const size = parseInt(text(header.subarray(124, 136)).trim() || '0', 8)
    if (Number.isNaN(size)) throw new CheckError('This archive could not be read.')
    const type = String.fromCharCode(header[156])
    const data = tar.slice(at + 512, at + 512 + size)
    at += 512 + Math.ceil(size / 512) * 512
    if (type === 'x') {
      longName = /(?:^|\n)\d+ path=(.*)\n/.exec(new TextDecoder().decode(await bytes(data)))?.[1] ?? ''
      continue
    }
    if (type === 'L') {
      longName = text(await bytes(data))
      continue
    }
    const folder = isTar(header) && header[262] === 0 ? text(header.subarray(345, 500)) : ''
    const path = (longName || (folder ? `${folder}/` : '') + text(header.subarray(0, 100))).replace(/^(\.\/)+/, '')
    longName = ''
    if (type === '0' || type === '\0') files.set(path, () => bytes(data))
  }
  return files
}
