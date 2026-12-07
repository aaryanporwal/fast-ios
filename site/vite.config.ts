import { copyFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'
import preact from '@preact/preset-vite'

// page-mascot is a React component. @preact/preset-vite aliases react and
// react-dom to preact/compat, which cuts the script from about 70 KB to about
// 10 KB gzip. base './' keeps every URL relative, so dist/ works at a domain
// root or at a GitHub Pages project path such as /fast-ios/.
// The install script is copied from packaging/ on every build, so the site
// never serves an old copy (worker/index.ts serves it at / to curl).
const installScript = fileURLToPath(new URL('../packaging/install.sh', import.meta.url))

export default defineConfig({
  base: './',
  plugins: [
    preact(),
    {
      name: 'copy-install-script',
      writeBundle(options) {
        copyFileSync(installScript, `${options.dir}/install.sh`)
      },
    },
  ],
  build: { outDir: 'dist', assetsInlineLimit: 0 },
})
