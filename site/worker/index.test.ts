import assert from 'node:assert/strict'
import { afterEach, describe, it } from 'node:test'
import worker, {
  installCommand,
  parseClientEvent,
  parseRef,
  stampInstallScript,
  type Env,
  type ExecutionContextLike,
} from './index.ts'

const DEFAULT_POSTHOG_HOST = 'https://eu.i.posthog.com'
const DEFAULT_POSTHOG_TOKEN = 'phc_su2HJ523t48p8mpVLMmfqvSVJuY4JDT3CgWC78oZwYTF'

const SAMPLE_HTML = `<!doctype html><html><body>
  <code data-install-cmd>curl -fsSL https://fast.odinlabs.me | bash</code>
  <code data-install-cmd>curl -fsSL https://fast.odinlabs.me | bash</code>
</body></html>`

const SAMPLE_SCRIPT = `#!/bin/bash
set -euo pipefail

FASTIOS_INSTALL_REF="\${FASTIOS_INSTALL_REF:-}"
FASTIOS_INSTALL_ID="\${FASTIOS_INSTALL_ID:-}"

echo fast-ios
`

interface CapturedPostHog {
  url: string
  body: {
    api_key: string
    event: string
    distinct_id: string
    properties: Record<string, unknown>
  }
}

const realFetch = globalThis.fetch

afterEach(() => {
  globalThis.fetch = realFetch
})

function makeHarness(envOverrides: Partial<Env> = {}) {
  const events: CapturedPostHog[] = []
  const pending: Promise<unknown>[] = []

  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url
    const body = JSON.parse(String(init?.body ?? '{}'))
    events.push({ url, body })
    return new Response(JSON.stringify({ status: 1 }), { status: 200 })
  }) as typeof fetch

  const ctx: ExecutionContextLike = {
    waitUntil(p) {
      pending.push(p)
    },
  }

  const env: Env = {
    ASSETS: {
      async fetch(req: Request | URL | string) {
        const url = req instanceof URL ? req : new URL(typeof req === 'string' ? req : req.url)
        if (url.pathname === '/install.sh') {
          return new Response(SAMPLE_SCRIPT, {
            status: 200,
            headers: { 'content-type': 'text/plain' },
          })
        }
        if (url.pathname === '/') {
          return new Response(SAMPLE_HTML, {
            status: 200,
            headers: {
              'content-type': 'text/html; charset=utf-8',
              'content-length': String(SAMPLE_HTML.length),
              etag: '"abc"',
            },
          })
        }
        return new Response('not found', { status: 404 })
      },
    },
    ...envOverrides,
  }

  const flush = () => Promise.all(pending)
  return { env, ctx, events, flush }
}

describe('parseRef', () => {
  it('accepts valid campaign refs', () => {
    assert.equal(parseRef('x-fastios-1229'), 'x-fastios-1229')
    assert.equal(parseRef('li-fastios-1229'), 'li-fastios-1229')
    assert.equal(parseRef('x-fastios-1229-2'), 'x-fastios-1229-2')
    assert.equal(parseRef('hn'), 'hn')
    assert.equal(parseRef('a'.repeat(40)), 'a'.repeat(40))
  })

  it('rejects invalid refs', () => {
    for (const bad of [
      null,
      '',
      'X-fastios-1229',
      'x_fastios_1229',
      '-x-fastios',
      'x-fastios-',
      'x--fastios',
      "x-fastios' | sh",
      '$(whoami)',
      '<script>',
      'a b',
      'a'.repeat(41),
    ]) {
      assert.equal(parseRef(bad), null, `expected ${JSON.stringify(bad)} to be rejected`)
    }
  })
})

describe('parseClientEvent', () => {
  it('maps only allowed client events to PostHog names', () => {
    assert.equal(parseClientEvent('dmg'), 'site_dmg_click')
    assert.equal(parseClientEvent('brew_copy'), 'site_brew_copy')
    assert.equal(parseClientEvent('curl_copy'), 'site_curl_copy')
    assert.equal(parseClientEvent('view'), null)
    assert.equal(parseClientEvent('script'), null)
    assert.equal(parseClientEvent('other'), null)
    assert.equal(parseClientEvent(null), null)
  })
})

describe('installCommand', () => {
  it('quotes the URL for zsh when ref is present', () => {
    assert.equal(installCommand(null), 'curl -fsSL https://fast.odinlabs.me | bash')
    assert.equal(
      installCommand('x-fastios-1229'),
      "curl -fsSL 'https://fast.odinlabs.me/?ref=x-fastios-1229' | bash",
    )
  })
})

describe('stampInstallScript', () => {
  it('stamps valid ref and installId without allowing injection', () => {
    const id = '11111111-2222-4333-8444-555555555555'
    const out = stampInstallScript(SAMPLE_SCRIPT, 'x-fastios-1229', id)
    assert.match(out, /FASTIOS_INSTALL_REF="\$\{FASTIOS_INSTALL_REF:-x-fastios-1229\}"/)
    assert.match(out, /FASTIOS_INSTALL_ID="\$\{FASTIOS_INSTALL_ID:-11111111-2222-4333-8444-555555555555\}"/)

    const bad = stampInstallScript(SAMPLE_SCRIPT, "x'; rm -rf / #", 'not-a-uuid')
    assert.equal(bad, SAMPLE_SCRIPT)
  })
})

describe('worker fetch', () => {
  it('rewrites both install commands on / when ref is valid and sends site_view to PostHog', async () => {
    const { env, ctx, events, flush } = makeHarness()
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/?ref=x-fastios-1229', {
        headers: { 'user-agent': 'Mozilla/5.0' },
      }),
      env,
      ctx,
    )
    await flush()
    assert.equal(res.status, 200)
    assert.equal(res.headers.get('cache-control'), 'private, no-store')
    assert.equal(res.headers.get('content-length'), null)
    assert.equal(res.headers.get('etag'), null)
    const body = await res.text()
    const matches = body.match(/curl -fsSL 'https:\/\/fast\.odinlabs\.me\/\?ref=x-fastios-1229' \| bash/g)
    assert.equal(matches?.length, 2)
    assert.equal(events.length, 1)
    assert.equal(events[0].url, `${DEFAULT_POSTHOG_HOST}/capture/`)
    assert.equal(events[0].body.api_key, DEFAULT_POSTHOG_TOKEN)
    assert.equal(events[0].body.event, 'site_view')
    assert.deepEqual(events[0].body.properties, {
      ref: 'x-fastios-1229',
      source: 'site',
      $lib: 'fast-ios-site',
      $process_person_profile: false,
      $geoip_disable: true,
    })
  })

  it('ignores invalid ref on / and logs site_view as direct', async () => {
    const { env, ctx, events, flush } = makeHarness()
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/?ref=BAD!REF', {
        headers: { 'user-agent': 'Mozilla/5.0' },
      }),
      env,
      ctx,
    )
    await flush()
    assert.equal(res.status, 200)
    assert.equal(await res.text(), SAMPLE_HTML)
    assert.equal(events.length, 1)
    assert.equal(events[0].body.event, 'site_view')
    assert.equal(events[0].body.properties.ref, 'direct')
  })

  it('counts a returning visitor whose page revalidates with 304', async () => {
    const { env, ctx, events, flush } = makeHarness()
    env.ASSETS.fetch = async () => new Response(null, { status: 304 })
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/', {
        headers: { 'user-agent': 'Mozilla/5.0', 'if-none-match': '"abc"' },
      }),
      env,
      ctx,
    )
    await flush()
    assert.equal(res.status, 304)
    assert.equal(events.length, 1)
    assert.equal(events[0].body.event, 'site_view')
    assert.equal(events[0].body.properties.ref, 'direct')
  })

  it('serves link-preview bots the page without counting a view', async () => {
    for (const ua of [
      'Twitterbot/1.0',
      'LinkedInBot/1.0 (compatible; Mozilla/5.0; Apache-HttpClient +http://www.linkedin.com)',
      'Slackbot-LinkExpanding 1.0 (+https://api.slack.com/robots)',
      'facebookexternalhit/1.1',
      'Mozilla/5.0 (compatible; Discordbot/2.0; +https://discordapp.com)',
      'WhatsApp/2.23.20.0',
    ]) {
      const { env, ctx, events, flush } = makeHarness()
      const res = await worker.fetch(
        new Request('https://fast.odinlabs.me/?ref=x-fastios-1229', { headers: { 'user-agent': ua } }),
        env,
        ctx,
      )
      await flush()
      assert.equal(res.status, 200)
      assert.match(await res.text(), /ref=x-fastios-1229/)
      assert.equal(events.length, 0, `expected ${ua} not to count`)
    }
  })

  it('still counts people in in-app browsers and on Cubot phones', async () => {
    for (const ua of [
      'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148 Twitter for iPhone/10.50',
      'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148 [LinkedInApp]/9.30',
      'Mozilla/5.0 (Linux; Android 13; CUBOT NOTE 30) AppleWebKit/537.36 Chrome/120.0 Mobile Safari/537.36',
    ]) {
      const { env, ctx, events, flush } = makeHarness()
      await worker.fetch(
        new Request('https://fast.odinlabs.me/?ref=x-fastios-1229', { headers: { 'user-agent': ua } }),
        env,
        ctx,
      )
      await flush()
      assert.equal(events.length, 1, `expected ${ua} to count`)
    }
  })

  it('stamps ref + shared distinct_id into install.sh for curl/wget and logs site_script_fetch', async () => {
    for (const ua of ['curl/8.7.1', 'Wget/1.21.4']) {
      const { env, ctx, events, flush } = makeHarness()
      const res = await worker.fetch(
        new Request('https://fast.odinlabs.me/?ref=li-fastios-1229', {
          headers: { 'user-agent': ua },
        }),
        env,
        ctx,
      )
      await flush()
      assert.equal(res.status, 200)
      assert.equal(res.headers.get('content-type'), 'text/x-shellscript; charset=utf-8')
      assert.equal(res.headers.get('cache-control'), 'private, no-store')
      assert.equal(events.length, 1)
      const ev = events[0].body
      assert.equal(ev.event, 'site_script_fetch')
      assert.equal(ev.properties.ref, 'li-fastios-1229')
      assert.equal(ev.properties.install_ref, 'li-fastios-1229')

      const script = await res.text()
      assert.ok(script.includes('FASTIOS_INSTALL_REF="${FASTIOS_INSTALL_REF:-li-fastios-1229}"'))
      assert.ok(script.includes(`FASTIOS_INSTALL_ID="\${FASTIOS_INSTALL_ID:-${ev.distinct_id}}"`))
    }
  })

  it('serves /install.sh directly and stamps ref + install_id', async () => {
    const { env, ctx, events, flush } = makeHarness()
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/install.sh?ref=x-fastios-1229-2'),
      env,
      ctx,
    )
    await flush()
    assert.equal(res.status, 200)
    assert.equal(events.length, 1)
    assert.equal(events[0].body.event, 'site_script_fetch')
    const script = await res.text()
    assert.ok(script.includes('FASTIOS_INSTALL_REF="${FASTIOS_INSTALL_REF:-x-fastios-1229-2}"'))
    assert.ok(script.includes(`FASTIOS_INSTALL_ID="\${FASTIOS_INSTALL_ID:-${events[0].body.distinct_id}}"`))
  })

  it('redirects http script clients in production without logging, and skips prod PostHog on localhost', async () => {
    const prod = makeHarness()
    const redirectRes = await worker.fetch(
      new Request('http://fast.odinlabs.me/?ref=x-fastios-1229', {
        headers: { 'user-agent': 'curl/8.7.1' },
      }),
      prod.env,
      prod.ctx,
    )
    await prod.flush()
    assert.equal(redirectRes.status, 301)
    assert.equal(redirectRes.headers.get('location'), 'https://fast.odinlabs.me/?ref=x-fastios-1229')
    assert.equal(prod.events.length, 0)

    // Localhost without POSTHOG_HOST override: serves stamped script, does not hit prod PostHog.
    const local = makeHarness()
    const localRes = await worker.fetch(
      new Request('http://localhost:8787/?ref=x-fastios-1229', {
        headers: { 'user-agent': 'curl/8.7.1' },
      }),
      local.env,
      local.ctx,
    )
    await local.flush()
    assert.equal(localRes.status, 200)
    assert.match(await localRes.text(), /FASTIOS_INSTALL_REF="\$\{FASTIOS_INSTALL_REF:-x-fastios-1229\}"/)
    assert.equal(local.events.length, 0)

    // Localhost WITH POSTHOG_HOST override: sends to the override host (used in local e2e tests).
    const localOverride = makeHarness({ POSTHOG_HOST: 'http://127.0.0.1:9999' })
    const overrideRes = await worker.fetch(
      new Request('http://fast.odinlabs.me/?ref=x-fastios-1229', {
        headers: { 'user-agent': 'curl/8.7.1', 'cf-connecting-ip': '127.0.0.1' },
      }),
      localOverride.env,
      localOverride.ctx,
    )
    await localOverride.flush()
    assert.equal(overrideRes.status, 200)
    assert.equal(localOverride.events.length, 1)
    assert.equal(localOverride.events[0].url, 'http://127.0.0.1:9999/capture/')
  })

  it('records valid POST /t beacons to PostHog and returns 204', async () => {
    const { env, ctx, events, flush } = makeHarness()
    const res1 = await worker.fetch(
      new Request('https://fast.odinlabs.me/t?e=dmg&ref=x-fastios-1229', { method: 'POST' }),
      env,
      ctx,
    )
    const res2 = await worker.fetch(
      new Request('https://fast.odinlabs.me/t?e=brew_copy&ref=BAD!', { method: 'POST' }),
      env,
      ctx,
    )
    const res3 = await worker.fetch(
      new Request('https://fast.odinlabs.me/t?e=unknown&ref=x-fastios-1229', { method: 'POST' }),
      env,
      ctx,
    )
    await flush()
    assert.equal(res1.status, 204)
    assert.equal(res2.status, 204)
    assert.equal(res3.status, 204)
    assert.equal(events.length, 2)
    assert.equal(events[0].body.event, 'site_dmg_click')
    assert.equal(events[0].body.properties.ref, 'x-fastios-1229')
    assert.equal(events[1].body.event, 'site_brew_copy')
    assert.equal(events[1].body.properties.ref, 'direct')
  })

  it('rejects non-POST requests to /t with 405', async () => {
    const { env, ctx, events, flush } = makeHarness()
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/t?e=dmg&ref=x-fastios-1229', { method: 'GET' }),
      env,
      ctx,
    )
    await flush()
    assert.equal(res.status, 405)
    assert.equal(events.length, 0)
  })

  it('does not record view on HEAD /', async () => {
    const { env, ctx, events, flush } = makeHarness()
    const res = await worker.fetch(new Request('https://fast.odinlabs.me/', { method: 'HEAD' }), env, ctx)
    await flush()
    assert.equal(res.status, 200)
    assert.equal(events.length, 0)
  })
})
