// CommonJS config on purpose: Vite loads a .cjs config in memory, while an ESM
// config (vite.config.ts) is written to node_modules/.vite-temp first, which
// fails when node_modules is read-only (shared/symlinked install, sandbox), and then
// `npm run build` fails. `@ts-check` keeps this one file type-checked by `npm run check`
// (tsconfig has allowJs only: no other .js file is checked).
// @ts-check
const { resolve } = require("node:path");

const port = Number(process.env.PORT) || 1420;

/** @type {import("vite").UserConfig} */
const config = {
  clearScreen: false,
  server: {
    port,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**", "**/.legato/**"] },
  },
  build: {
    target: "es2022",
    // the guide window bundles both guides and both third-party licence notices as text
    // (~730 kB, src/guide.ts): read from disk inside the app, never downloaded, so the default
    // 500 kB warning is meaningless for it. Every other chunk is under 60 kB.
    chunkSizeWarningLimit: 1000,
    rollupOptions: {
      input: {
        main: resolve(__dirname, "index.html"),
        settings: resolve(__dirname, "settings.html"),
        guide: resolve(__dirname, "guide.html"),
        splash: resolve(__dirname, "splash.html"),
        eula: resolve(__dirname, "eula.html"),
      },
    },
  },
};

module.exports = config;
