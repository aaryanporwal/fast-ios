import assert from 'node:assert/strict'
import { describe, it } from 'node:test'
import worker, { installCommand, parseClientEvent, parseRef, type Env } from './index.ts'

const SAMPLE_HTML = `<!doctype html><html><body>
  <code data-install-cmd>curl -fsSL https://fast.odinlabs.me | bash</code>
  <code data-install-cmd>curl -fsSL https://fast.odinlabs.me | bash</code>
</body></html>`

const SAMPLE_SCRIPT = '#!/bin/bash\necho fast-ios\n'

function makeEnv() {
  const points: Array<{ blobs?: unknown[]; doubles?: number[]; indexes?: unknown[] }> = []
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
    SITE_EVENTS: {
      writeDataPoint(event) {
        if (event) points.push(event)
      },
    },
  }
  return { env, points }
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
      '<script>',
      'a b',
      'a'.repeat(41),
    ]) {
      assert.equal(parseRef(bad), null, `expected ${JSON.stringify(bad)} to be rejected`)
    }
  })
})

describe('parseClientEvent', () => {
  it('accepts only allowed client events', () => {
    assert.equal(parseClientEvent('dmg'), 'dmg')
    assert.equal(parseClientEvent('brew_copy'), 'brew_copy')
    assert.equal(parseClientEvent('curl_copy'), 'curl_copy')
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

describe('worker fetch', () => {
  it('rewrites both install commands on / when ref is valid and logs view', async () => {
    const { env, points } = makeEnv()
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/?ref=x-fastios-1229', {
        headers: { 'user-agent': 'Mozilla/5.0' },
      }),
      env,
    )
    assert.equal(res.status, 200)
    assert.equal(res.headers.get('cache-control'), 'private, no-store')
    assert.equal(res.headers.get('content-length'), null)
    assert.equal(res.headers.get('etag'), null)
    const body = await res.text()
    const matches = body.match(/curl -fsSL 'https:\/\/fast\.odinlabs\.me\/\?ref=x-fastios-1229' \| bash/g)
    assert.equal(matches?.length, 2)
    assert.deepEqual(points, [
      { blobs: ['view', 'x-fastios-1229'], doubles: [1], indexes: ['x-fastios-1229'] },
    ])
  })

  it('ignores invalid ref on / and logs view as direct', async () => {
    const { env, points } = makeEnv()
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/?ref=BAD!REF', {
        headers: { 'user-agent': 'Mozilla/5.0' },
      }),
      env,
    )
    assert.equal(res.status, 200)
    const body = await res.text()
    assert.equal(body, SAMPLE_HTML)
    assert.deepEqual(points, [{ blobs: ['view', 'direct'], doubles: [1], indexes: ['direct'] }])
  })

  it('counts a returning visitor whose page revalidates with 304', async () => {
    const { env, points } = makeEnv()
    env.ASSETS.fetch = async () => new Response(null, { status: 304 })
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/', {
        headers: { 'user-agent': 'Mozilla/5.0', 'if-none-match': '"abc"' },
      }),
      env,
    )
    assert.equal(res.status, 304)
    assert.deepEqual(points, [{ blobs: ['view', 'direct'], doubles: [1], indexes: ['direct'] }])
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
      const { env, points } = makeEnv()
      const res = await worker.fetch(
        new Request('https://fast.odinlabs.me/?ref=x-fastios-1229', { headers: { 'user-agent': ua } }),
        env,
      )
      assert.equal(res.status, 200)
      assert.match(await res.text(), /ref=x-fastios-1229/)
      assert.equal(points.length, 0, `expected ${ua} not to count`)
    }
  })

  it('still counts people in in-app browsers and on Cubot phones', async () => {
    for (const ua of [
      'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148 Twitter for iPhone/10.50',
      'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148 [LinkedInApp]/9.30',
      'Mozilla/5.0 (Linux; Android 13; CUBOT NOTE 30) AppleWebKit/537.36 Chrome/120.0 Mobile Safari/537.36',
    ]) {
      const { env, points } = makeEnv()
      await worker.fetch(
        new Request('https://fast.odinlabs.me/?ref=x-fastios-1229', { headers: { 'user-agent': ua } }),
        env,
      )
      assert.equal(points.length, 1, `expected ${ua} to count`)
    }
  })

  it('serves install.sh to curl and wget with ref param and logs script', async () => {
    for (const ua of ['curl/8.7.1', 'Wget/1.21.4']) {
      const { env, points } = makeEnv()
      const res = await worker.fetch(
        new Request('https://fast.odinlabs.me/?ref=li-fastios-1229', {
          headers: { 'user-agent': ua },
        }),
        env,
      )
      assert.equal(res.status, 200)
      assert.equal(res.headers.get('content-type'), 'text/x-shellscript; charset=utf-8')
      assert.equal(await res.text(), SAMPLE_SCRIPT)
      assert.deepEqual(points, [
        { blobs: ['script', 'li-fastios-1229'], doubles: [1], indexes: ['li-fastios-1229'] },
      ])
    }
  })

  it('serves /install.sh directly and logs script with ref', async () => {
    const { env, points } = makeEnv()
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/install.sh?ref=x-fastios-1229-2'),
      env,
    )
    assert.equal(res.status, 200)
    assert.equal(await res.text(), SAMPLE_SCRIPT)
    assert.deepEqual(points, [
      { blobs: ['script', 'x-fastios-1229-2'], doubles: [1], indexes: ['x-fastios-1229-2'] },
    ])
  })

  it('redirects http script clients in production without logging, but serves localhost over http', async () => {
    const prod = makeEnv()
    const redirectRes = await worker.fetch(
      new Request('http://fast.odinlabs.me/?ref=x-fastios-1229', {
        headers: { 'user-agent': 'curl/8.7.1' },
      }),
      prod.env,
    )
    assert.equal(redirectRes.status, 301)
    assert.equal(redirectRes.headers.get('location'), 'https://fast.odinlabs.me/?ref=x-fastios-1229')
    assert.equal(prod.points.length, 0)

    const local = makeEnv()
    const localRes = await worker.fetch(
      new Request('http://localhost:8787/?ref=x-fastios-1229', {
        headers: { 'user-agent': 'curl/8.7.1' },
      }),
      local.env,
    )
    assert.equal(localRes.status, 200)
    assert.equal(await localRes.text(), SAMPLE_SCRIPT)
    assert.deepEqual(local.points, [
      { blobs: ['script', 'x-fastios-1229'], doubles: [1], indexes: ['x-fastios-1229'] },
    ])

    // wrangler dev rewrites request.url to the configured route host, with cf-connecting-ip 127.0.0.1.
    const wranglerLocal = makeEnv()
    const wranglerRes = await worker.fetch(
      new Request('http://fast.odinlabs.me/?ref=x-fastios-1229', {
        headers: { 'user-agent': 'curl/8.7.1', 'cf-connecting-ip': '127.0.0.1' },
      }),
      wranglerLocal.env,
    )
    assert.equal(wranglerRes.status, 200)
    assert.equal(await wranglerRes.text(), SAMPLE_SCRIPT)
    assert.deepEqual(wranglerLocal.points, [
      { blobs: ['script', 'x-fastios-1229'], doubles: [1], indexes: ['x-fastios-1229'] },
    ])
  })

  it('records valid POST /t beacons and returns 204', async () => {
    const { env, points } = makeEnv()
    const res1 = await worker.fetch(
      new Request('https://fast.odinlabs.me/t?e=dmg&ref=x-fastios-1229', { method: 'POST' }),
      env,
    )
    const res2 = await worker.fetch(
      new Request('https://fast.odinlabs.me/t?e=brew_copy&ref=BAD!', { method: 'POST' }),
      env,
    )
    const res3 = await worker.fetch(
      new Request('https://fast.odinlabs.me/t?e=unknown&ref=x-fastios-1229', { method: 'POST' }),
      env,
    )
    assert.equal(res1.status, 204)
    assert.equal(res2.status, 204)
    assert.equal(res3.status, 204)
    assert.deepEqual(points, [
      { blobs: ['dmg', 'x-fastios-1229'], doubles: [1], indexes: ['x-fastios-1229'] },
      { blobs: ['brew_copy', 'direct'], doubles: [1], indexes: ['direct'] },
    ])
  })

  it('rejects non-POST requests to /t with 405', async () => {
    const { env, points } = makeEnv()
    const res = await worker.fetch(
      new Request('https://fast.odinlabs.me/t?e=dmg&ref=x-fastios-1229', { method: 'GET' }),
      env,
    )
    assert.equal(res.status, 405)
    assert.equal(points.length, 0)
  })

  it('does not record view on HEAD /', async () => {
    const { env, points } = makeEnv()
    const res = await worker.fetch(new Request('https://fast.odinlabs.me/', { method: 'HEAD' }), env)
    assert.equal(res.status, 200)
    assert.equal(points.length, 0)
  })
})
