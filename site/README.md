# fast-ios site (`fast.odinlabs.me`)

Static landing page (Vite + Preact) fronted by a Cloudflare Worker (`worker/index.ts`, configured in `wrangler.jsonc`).

## Local development and tests

```bash
bun install
bun run build
bun run test
bunx wrangler dev
```

Local `wrangler dev` requests do **not** send events to production PostHog unless `POSTHOG_HOST` is explicitly overridden.

<details>
<summary><b>The app checker</b>: after changing the rules, run <code>cargo xtask wasm</code></summary>

## The app checker ("Try it on your app")

`src/checker/fios.wasm` is `crates/fios-wasm`, the command's own app reading and rules, compiled to WebAssembly. It runs in the visitor's browser and uploads nothing. It is committed because the deploy has no Rust: after changing the rules or the app reading, run `cargo xtask wasm` (`cargo xtask check` fails until you do) and commit the result.

The sample app is a link to VideoLAN's own VLC for iOS build. The "See VLC's result" button shows `src/checker/vlc.json`, read from that same build by `scripts/example.ts`; change the link and the file together.

</details>

## Deploy

Cloudflare Workers Builds deploys `site/` automatically on every push to `main` that changes `site/*`. To deploy by hand:

```bash
bun run build && CLOUDFLARE_ACCOUNT_ID=<account_id> bunx wrangler deploy
```

<details>
<summary><b>Per-post links</b>: add <code>?ref=x-fastios-1229</code> to see which post brought people</summary>

## Per-post `?ref=` attribution

Use plain query parameters on `https://fast.odinlabs.me/` — no redirects, shorteners, or cookies:

- Convention: `<platform>-<product>-<MMDD>` with an optional `-N` suffix (e.g. `https://fast.odinlabs.me/?ref=x-fastios-1229`, `https://fast.odinlabs.me/?ref=li-fastios-1229`, `https://fast.odinlabs.me/?ref=x-fastios-1229-2`).
- Validation: lowercase ASCII letters, digits, and single internal hyphens (`^[a-z0-9]+(?:-[a-z0-9]+)*$`), max 40 characters. Anything else is ignored.
- Behavior:
  - The page shows everyone the same command, `curl -fsSL https://fast.odinlabs.me | bash`. Opening `/?ref=<ref>` stores `<ref>` in `sessionStorage` for that tab, so views, Copy clicks and DMG clicks count toward the post.
  - Installs from the page's command count as `direct`, so a post is compared by views and clicks, not finished installs. To track installs too, put `curl -fsSL 'https://fast.odinlabs.me/?ref=<ref>' | bash` in the post itself.
  - `curl` / `wget` requests to `/?ref=<ref>` (or `/install.sh?ref=<ref>`) receive `install.sh` directly, stamped with the validated `ref` and a fresh random `installId`.
  - On a fresh Mac install (when analytics is not opted out and `analytics.json` does not already exist), `install.sh` saves `installId`, `installRef`, and `installSource: "curl"` to `~/Library/Application Support/fast-ios/analytics.json`. Subsequent CLI, MCP, and menu-bar app events use that `installId` as their PostHog `distinct_id` and attach `install_ref` and `install_source`.
  - Client events (`dmg`, `brew_copy`, `curl_copy`) are sent via same-origin `navigator.sendBeacon` to `POST /t`; the DMG link stays a direct link to GitHub Releases.

</details>

<details>
<summary><b>PostHog</b>: the events, the funnel and the SQL for a per-post table</summary>

## PostHog (EU) events

The Worker sends anonymous, personless events (`$process_person_profile: false`, `$geoip_disable: true`) server-side to the same PostHog EU project used by `crates/fios-analytics`:

| Event | When | Key properties |
| --- | --- | --- |
| `site_view` | Browser `GET /` (200 or 304, skipping link-preview bots/crawlers) | `ref`, `source: "site"` |
| `site_curl_copy` | Click **Copy** on either curl command (`POST /t?e=curl_copy`) | `ref`, `source: "site"` |
| `site_brew_copy` | Click **Copy** on the Homebrew command (`POST /t?e=brew_copy`) | `ref`, `source: "site"` |
| `site_dmg_click` | Click **Download the DMG** (`POST /t?e=dmg`) | `ref`, `source: "site"` |
| `site_script_fetch` | `curl`/`wget` `GET /` or `GET /install.sh` | `ref`, `install_ref` (when valid), `source: "site"`, `distinct_id = installId` |
| `cli_command`, `mcp_tool`, `app_*` | Existing app/CLI/MCP events (`crates/fios-analytics`) | `install_ref`, `install_source` (`curl` / `brew` / `dmg`), `distinct_id = installId` |

**How the funnel joins:**
- **Site engagement (`site_view` → copy / DMG click):** joined by `ref` (aggregate per post). `site_script_fetch` is `direct` unless the command itself had `?ref=`.
- **Install → usage → 7-day retention (`site_script_fetch` → first app/CLI/MCP event → active 7+ days later):** joined per Mac by the shared anonymous `distinct_id` (`installId`) **and** tagged with `install_ref`.
- **DMG and Homebrew:** counted to the click (`site_dmg_click`, `site_brew_copy`); fresh installs record `install_source: "dmg"` or `"brew"` on app/CLI/MCP events without redirects or prompts.

### PostHog Funnel UI (install → active use)

In PostHog EU (**Product analytics → + New insight → Funnels**):

1. **Step 1:** `site_script_fetch`
2. **Step 2:** `cli_command` (or create a PostHog Action matching `source IN ('cli', 'mcp', 'app')` to include menu-bar and MCP usage)
3. **Step 3 (optional):** same event/action with conversion window set to **14 days** (or use **Retention** filtered by `install_ref = x-fastios-1229`)
4. **Breakdown by:** `ref` (on Step 1) or `install_ref`

### HogQL SQL Insight (full per-post funnel table)

In PostHog EU (**SQL / HogQL → New SQL insight**):

```sql
WITH
  site AS (
    SELECT
      properties.ref AS ref,
      countIf(event = 'site_view') AS views,
      countIf(event = 'site_curl_copy') AS curl_copies,
      countIf(event = 'site_brew_copy') AS brew_copies,
      countIf(event = 'site_dmg_click') AS dmg_clicks,
      countIf(event = 'site_script_fetch') AS script_fetches
    FROM events
    WHERE event IN (
      'site_view', 'site_curl_copy', 'site_brew_copy', 'site_dmg_click', 'site_script_fetch'
    )
      AND timestamp >= now() - INTERVAL 30 DAY
    GROUP BY ref
  ),
  macs AS (
    SELECT
      coalesce(nullIf(properties.install_ref, ''), 'direct') AS ref,
      distinct_id,
      min(timestamp) AS first_seen,
      max(timestamp) AS last_seen
    FROM events
    WHERE properties.source IN ('cli', 'mcp', 'app')
      AND timestamp >= now() - INTERVAL 90 DAY
    GROUP BY ref, distinct_id
  ),
  mac_summary AS (
    SELECT
      ref,
      countIf(first_seen >= now() - INTERVAL 30 DAY) AS installed_macs,
      countIf(
        first_seen >= now() - INTERVAL 30 DAY
        AND last_seen >= first_seen + INTERVAL 7 DAY
      ) AS active_7d_macs
    FROM macs
    GROUP BY ref
  )
SELECT
  coalesce(site.ref, mac_summary.ref) AS ref,
  coalesce(site.views, 0) AS views,
  coalesce(site.curl_copies, 0) AS curl_copies,
  coalesce(site.brew_copies, 0) AS brew_copies,
  coalesce(site.dmg_clicks, 0) AS dmg_clicks,
  coalesce(site.script_fetches, 0) AS script_fetches,
  coalesce(mac_summary.installed_macs, 0) AS installed_macs,
  coalesce(mac_summary.active_7d_macs, 0) AS active_7d_macs
FROM site
FULL OUTER JOIN mac_summary ON site.ref = mac_summary.ref
ORDER BY installed_macs DESC, script_fetches DESC, views DESC
```

</details>
