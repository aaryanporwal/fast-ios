// Serves the landing page (static files in dist/), the install script, and
// anonymous per-ref event counting sent server-side to PostHog (EU).
// `curl -fsSL fast.odinlabs.me | bash` works because a request to / from curl
// or Wget gets packaging/install.sh (copied to dist/install.sh at build time);
// a browser gets the page. /install.sh serves the script to anyone.
// POST /t accepts same-origin sendBeacon events (DMG click, Homebrew/curl copy).

export interface ExecutionContextLike {
  waitUntil(promise: Promise<unknown>): void
}

export interface Env {
  ASSETS: { fetch(request: Request | URL | string): Promise<Response> }
  /** Override PostHog ingestion host (for local testing); defaults to EU. */
  POSTHOG_HOST?: string
  /** Override PostHog public project token; empty string disables sending. */
  POSTHOG_TOKEN?: string
}

// Same public write-only project token as crates/fios-analytics/src/lib.rs.
const DEFAULT_POSTHOG_HOST = 'https://eu.i.posthog.com'
const DEFAULT_POSTHOG_TOKEN = 'phc_su2HJ523t48p8mpVLMmfqvSVJuY4JDT3CgWC78oZwYTF'

const SCRIPT_CLIENT = /^(curl|wget)\//i
// Link-preview fetchers and crawlers, which would otherwise count as views of
// the post they unfurl. Cubot is a phone brand, not a bot.
const BOT =
  /(?<!cu)bot\b|crawler|spider|facebookexternalhit|meta-externalagent|^whatsapp\/|slack-imgproxy|skypeuripreview|embedly|iframely|mastodon\/|bluesky cardyb/i
const REF_RE = /^[a-z0-9]+(?:-[a-z0-9]+)*$/
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/
const MAX_REF_LEN = 40
const DIRECT_REF = 'direct'
const INSTALL_ORIGIN = 'https://fast.odinlabs.me'
const DEFAULT_INSTALL_CMD = `curl -fsSL ${INSTALL_ORIGIN} | bash`

const REF_PLACEHOLDER = 'FASTIOS_INSTALL_REF="${FASTIOS_INSTALL_REF:-}"'
const ID_PLACEHOLDER = 'FASTIOS_INSTALL_ID="${FASTIOS_INSTALL_ID:-}"'

export type PostHogSiteEvent =
  | 'site_view'
  | 'site_script_fetch'
  | 'site_dmg_click'
  | 'site_brew_copy'
  | 'site_curl_copy'

const CLIENT_EVENT_MAP: Record<string, PostHogSiteEvent> = {
  dmg: 'site_dmg_click',
  brew_copy: 'site_brew_copy',
  curl_copy: 'site_curl_copy',
}

export function parseRef(raw: string | null): string | null {
  if (!raw || raw.length > MAX_REF_LEN) return null
  return REF_RE.test(raw) ? raw : null
}

export function parseClientEvent(raw: string | null): PostHogSiteEvent | null {
  if (!raw) return null
  return CLIENT_EVENT_MAP[raw] ?? null
}

export function installCommand(ref: string | null): string {
  return ref ? `curl -fsSL '${INSTALL_ORIGIN}/?ref=${ref}' | bash` : DEFAULT_INSTALL_CMD
}

export function stampInstallScript(script: string, ref: string | null, installId: string | null): string {
  const validRef = parseRef(ref)
  let out = script
  if (validRef) {
    out = out.replace(REF_PLACEHOLDER, `FASTIOS_INSTALL_REF="\${FASTIOS_INSTALL_REF:-${validRef}}"`)
  }
  if (installId && UUID_RE.test(installId)) {
    out = out.replace(ID_PLACEHOLDER, `FASTIOS_INSTALL_ID="\${FASTIOS_INSTALL_ID:-${installId}}"`)
  }
  return out
}

function isLocal(request: Request, url: URL): boolean {
  if (url.hostname === 'localhost' || url.hostname === '127.0.0.1' || url.hostname === '[::1]') {
    return true
  }
  const ip = request.headers.get('cf-connecting-ip')
  return ip === '127.0.0.1' || ip === '::1'
}

function record(
  request: Request,
  url: URL,
  env: Env,
  ctx: ExecutionContextLike | undefined,
  event: PostHogSiteEvent,
  ref: string | null,
  distinctId?: string,
): void {
  // Never send local dev traffic to production PostHog unless POSTHOG_HOST is overridden.
  if (isLocal(request, url) && !env.POSTHOG_HOST) return
  const token = env.POSTHOG_TOKEN ?? DEFAULT_POSTHOG_TOKEN
  if (!token) return
  const host = (env.POSTHOG_HOST ?? DEFAULT_POSTHOG_HOST).replace(/\/+$/, '')

  const properties: Record<string, string | boolean> = {
    ref: ref ?? DIRECT_REF,
    source: 'site',
    $lib: 'fast-ios-site',
    $process_person_profile: false,
    $geoip_disable: true,
  }
  if (event === 'site_script_fetch' && ref) {
    properties.install_ref = ref
  }

  const promise = fetch(`${host}/capture/`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      api_key: token,
      event,
      distinct_id: distinctId ?? crypto.randomUUID(),
      properties,
    }),
  })
    .then(() => undefined)
    .catch(() => undefined)

  ctx?.waitUntil(promise)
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
  async fetch(request: Request, env: Env, ctx?: ExecutionContextLike): Promise<Response> {
    const url = new URL(request.url)
    const ref = parseRef(url.searchParams.get('ref'))

    if (url.pathname === '/t') {
      if (request.method !== 'POST') {
        return new Response(null, { status: 405, headers: { allow: 'POST' } })
      }
      const event = parseClientEvent(url.searchParams.get('e'))
      if (event) record(request, url, env, ctx, event, ref)
      return new Response(null, { status: 204, headers: { 'cache-control': 'no-store' } })
    }

    const agent = request.headers.get('user-agent') ?? ''
    if (url.pathname === '/install.sh' || (url.pathname === '/' && SCRIPT_CLIENT.test(agent))) {
      // Plain http can be changed on the way; send script clients to https.
      if (url.protocol === 'http:' && !isLocal(request, url)) {
        url.protocol = 'https:'
        return Response.redirect(url.toString(), 301)
      }
      const script = await env.ASSETS.fetch(new URL('/install.sh', url))
      const headers = {
        'content-type': 'text/x-shellscript; charset=utf-8',
        'cache-control': 'private, no-store',
        vary: 'user-agent',
      }
      if (request.method === 'GET' && script.status === 200) {
        const installId = crypto.randomUUID()
        record(request, url, env, ctx, 'site_script_fetch', ref, installId)
        const stamped = stampInstallScript(await script.text(), ref, installId)
        return new Response(stamped, { status: 200, headers })
      }
      return new Response(script.body, { status: script.status, headers })
    }

    const response = await env.ASSETS.fetch(request)
    if (url.pathname === '/' && request.method === 'GET') {
      // 304 is a returning visitor whose browser revalidated its cached page.
      const served = response.status === 200 || response.status === 304
      if (served && !BOT.test(agent)) record(request, url, env, ctx, 'site_view', ref)
      if (ref && response.status === 200) return rewriteInstallCmd(response, ref)
    }
    return response
  },
}
