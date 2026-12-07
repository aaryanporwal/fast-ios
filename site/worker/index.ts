    if (url.pathname === '/install.sh' || (url.pathname === '/' && SCRIPT_CLIENT.test(agent))) {
      // Plain http could be tampered with on the way; send script clients to https.
      if (url.protocol === 'http:') {
        url.protocol = 'https:'
        return Response.redirect(url.toString(), 301)
      }
// Serves the landing page (static files in dist/) and the install script.
// `curl -fsSL fast.odinlabs.me | bash` works because a request to / from curl
// or Wget gets packaging/install.sh (copied to dist/install.sh at build time);
// a browser gets the page. /install.sh serves the script to anyone.
interface Env {
  ASSETS: { fetch(request: Request | string): Promise<Response> }
}

const SCRIPT_CLIENT = /^(curl|wget)\//i

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url)
    const agent = request.headers.get('user-agent') ?? ''
    if (url.pathname === '/install.sh' || (url.pathname === '/' && SCRIPT_CLIENT.test(agent))) {
      // Plain http can be changed on the way; send script clients to https.
      if (url.protocol === 'http:') {
        url.protocol = 'https:'
        return Response.redirect(url.toString(), 301)
      }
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
    return env.ASSETS.fetch(request)
  },
}
