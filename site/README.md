# fast-ios site (`fast.odinlabs.me`)

Static landing page (Vite + Preact) fronted by a Cloudflare Worker (`worker/index.ts`, configured in `wrangler.jsonc`).

## Local development and tests

```bash
bun install
bun run build
bun run test
bunx wrangler dev
```

## Deploy

Cloudflare Workers Builds deploys `site/` automatically on every push to `main` that changes `site/*`. To deploy by hand:

```bash
bun run build && CLOUDFLARE_ACCOUNT_ID=<account_id> bunx wrangler deploy
```

## Per-post `?ref=` attribution

Use plain query parameters on `https://fast.odinlabs.me/` — no redirects, shorteners, or cookies:

- Convention: `<platform>-<product>-<MMDD>` with an optional `-N` suffix (e.g. `https://fast.odinlabs.me/?ref=x-fastios-1229`, `https://fast.odinlabs.me/?ref=li-fastios-1229`, `https://fast.odinlabs.me/?ref=x-fastios-1229-2`).
- Validation: lowercase ASCII letters, digits, and single internal hyphens (`^[a-z0-9]+(?:-[a-z0-9]+)*$`), max 40 characters. Anything else is ignored.
- Behavior:
  - Opening `/?ref=<ref>` updates both displayed and copyable `curl` commands on the page to `curl -fsSL 'https://fast.odinlabs.me/?ref=<ref>' | bash` (single-quoted for zsh) and stores `<ref>` in `sessionStorage` for that tab.
  - `curl` / `wget` requests to `/?ref=<ref>` (or `/install.sh?ref=<ref>`) still receive `install.sh` directly.
  - Client events (`dmg`, `brew_copy`, `curl_copy`) are sent via same-origin `navigator.sendBeacon` to `POST /t`; the DMG link stays a direct link to GitHub Releases.

## Workers Analytics Engine dataset

Events are written to the `fast_ios_site_events` dataset (binding `SITE_EVENTS` in `wrangler.jsonc`), which Cloudflare creates automatically on the first write (included on the Workers Free plan: 100k writes/day, 10k reads/day).

| Field | Value |
| --- | --- |
| `blob1` | Event: `view`, `script`, `dmg`, `brew_copy`, or `curl_copy` |
| `blob2` | Validated `ref`, or `direct` when absent/invalid |
| `double1` | `1` |
| `index1` | Same as `blob2` (sampling key) |

`view` counts repeat visits too, and skips known link-preview bots and crawlers by user agent (checked, never stored).

### Querying per-ref counts

Create a Cloudflare API token with **Account → Account Analytics → Read** permission, then query the Workers Analytics Engine SQL API:

```bash
curl -sS "https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID/analytics_engine/sql" \
  -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
  --data "
SELECT
  blob2 AS ref,
  sumIf(_sample_interval, blob1 = 'view') AS views,
  sumIf(_sample_interval, blob1 = 'curl_copy') AS curl_copies,
  sumIf(_sample_interval, blob1 = 'script') AS script_fetches,
  sumIf(_sample_interval, blob1 = 'brew_copy') AS brew_copies,
  sumIf(_sample_interval, blob1 = 'dmg') AS dmg_clicks
FROM fast_ios_site_events
WHERE timestamp >= NOW() - INTERVAL '30' DAY
GROUP BY ref
ORDER BY script_fetches DESC, views DESC
FORMAT TabSeparatedWithNames
"
```

Remove `FORMAT TabSeparatedWithNames` for JSON output.
