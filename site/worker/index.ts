// Serves the landing page (static files in dist/), the install script, and
// anonymous per-ref event counting via Workers Analytics Engine.
// `curl -fsSL fast.odinlabs.me | bash` works because a request to / from curl
// or Wget gets packaging/install.sh (copied to dist/install.sh at build time);
// a browser gets the page. /install.sh serves the script to anyone.
// POST /t accepts same-origin sendBeacon events (DMG click, Homebrew/curl copy).

export interface AnalyticsEngineDataset {
  writeDataPoint(event?: {
    blobs?: (string | ArrayBuffer | null)[]
    doubles?: number[]
    indexes?: (string | ArrayBuffer | null)[]
  }): void
}

export interface Env {
  ASSETS: { fetch(request: Request | URL | string): Promise<Response> }
  SITE_EVENTS?: AnalyticsEngineDataset
}

const SCRIPT_CLIENT = /^(curl|wget)\//i
// Link-preview fetchers and crawlers, which would otherwise count as views of
// the post they unfurl. Cubot is a phone brand, not a bot.
const BOT = /(?<!cu)bot\b|crawler|spider|facebookexternalhit|meta-externalagent|^whatsapp\/|slack-imgproxy|skypeuripreview|embedly|iframely|mastodon\/|bluesky cardyb/i
const REF_RE = /^[a-z0-9]+(?:-[a-z0-9]+)*$/
const MAX_REF_LEN = 40
const DIRECT_REF = 'direct'
const INSTALL_ORIGIN = 'https://fast.odinlabs.me'
const DEFAULT_INSTALL_CMD = `curl -fsSL ${INSTALL_ORIGIN} | bash`

export type SiteEvent = 'view' | 'script' | 'dmg' | 'brew_copy' | 'curl_copy'
const CLIENT_EVENTS = new Set<SiteEvent>(['dmg', 'brew_copy', 'curl_copy'])

export function parseRef(raw: string | null): string | null {
  if (!raw || raw.length > MAX_REF_LEN) return null
  return REF_RE.test(raw) ? raw : null
}

export function parseClientEvent(raw: string | null): SiteEvent | null {
  if (!raw || !CLIENT_EVENTS.has(raw as SiteEvent)) return null
  return raw as SiteEvent
}

export function installCommand(ref: string | null): string {
  return ref ? `curl -fsSL '${INSTALL_ORIGIN}/?ref=${ref}' | bash` : DEFAULT_INSTALL_CMD
}

function record(env: Env, event: SiteEvent, ref: string | null): void {
  const key = ref ?? DIRECT_REF
  env.SITE_EVENTS?.writeDataPoint({
    blobs: [event, key],
    doubles: [1],
    indexes: [key],
  })
}

function isLocal(request: Request, url: URL): boolean {
  if (url.hostname === 'localhost' || url.hostname === '127.0.0.1' || url.hostname === '[::1]') {
    return true
  }
  const ip = request.headers.get('cf-connecting-ip')
  return ip === '127.0.0.1' || ip === '::1'
}

async function rewriteInstallCmd(response: Response, ref: string): Promise<Response> {
  const cmd = installCommand(ref)
  const headers = new Headers(response.headers)
  headers.set('cache-control', 'private, no-store')
  headers.delete('content-length')
  headers.delete('etag')
  if (typeof HTMLRewriter !== 'undefined') {
    const rewritten = new HTMLRewriter()
      .on('code[data-install-cmd]', {
        element(el) {
          el.setInnerContent(cmd)
        },
      })
      .transform(response)
    return new Response(rewritten.body, { status: rewritten.status, headers })
  }
  const html = await response.text()
  const updated = html.replaceAll(
    `<code data-install-cmd>${DEFAULT_INSTALL_CMD}</code>`,
    `<code data-install-cmd>${cmd}</code>`,
  )
  return new Response(updated, { status: response.status, headers })
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url)
    const ref = parseRef(url.searchParams.get('ref'))

    if (url.pathname === '/t') {
      if (request.method !== 'POST') {
        return new Response(null, { status: 405, headers: { allow: 'POST' } })
      }
      const event = parseClientEvent(url.searchParams.get('e'))
      if (event) record(env, event, ref)
      return new Response(null, { status: 204, headers: { 'cache-control': 'no-store' } })
    }

    const agent = request.headers.get('user-agent') ?? ''
    if (url.pathname === '/install.sh' || (url.pathname === '/' && SCRIPT_CLIENT.test(agent))) {
      // Plain http can be changed on the way; send script clients to https.
      if (url.protocol === 'http:' && !isLocal(request, url)) {
        url.protocol = 'https:'
        return Response.redirect(url.toString(), 301)
      }
      if (request.method === 'GET') record(env, 'script', ref)
      const script = await env.ASSETS.fetch(new URL('/install.sh', url))
      return new Response(script.body, {
        status: script.status,
        headers: {
          'content-type': 'text/x-shellscript; charset=utf-8',
          'cache-control': 'public, max-age=300',
          vary: 'user-agent',
        },
      })
    }

    const response = await env.ASSETS.fetch(request)
    if (url.pathname === '/' && request.method === 'GET') {
      // 304 is a returning visitor whose browser revalidated its cached page.
      const served = response.status === 200 || response.status === 304
      if (served && !BOT.test(agent)) record(env, 'view', ref)
      if (ref && response.status === 200) return rewriteInstallCmd(response, ref)
    }
    return response
  },
}
