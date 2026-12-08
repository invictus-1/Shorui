// Turns the pages in ui/ into one script and one style sheet for Android's WebView, from the one
// that came with Android 7 on. Run by android/build.ps1.
import { build } from 'esbuild';

await build({
  entryPoints: { app: 'app.js' },
  outdir: 'dist',
  bundle: true,
  minify: true,
  legalComments: 'none',
  format: 'iife',
  target: 'chrome51',
  logOverride: { 'unsupported-regexp': 'silent' },
});
