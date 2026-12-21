# Mysion

An AI chat app written in Rust with [egui](https://github.com/emilk/egui), for **Android** (and desktop for development).
It talks to [Cloudflare Workers AI](https://developers.cloudflare.com/workers-ai/) with streaming replies.
The look blends Grok's near-black minimalism, ChatGPT's history drawer and centered thread, and Claude's warm coral accent.

## Get the Android APK (GitHub Actions)

The Cloudflare keys are **not** entered in the app. They are compiled in at build time from repository secrets.

1. In this repo: **Settings -> Secrets and variables -> Actions -> New repository secret**, then add:
   - `CLOUDFLARE_ACCOUNT_ID` - Cloudflare dashboard -> AI -> Workers AI (right sidebar)
   - `CLOUDFLARE_API_TOKEN` - an API token with the **Workers AI** permission
2. Go to **Actions -> Build Android APK -> Run workflow** (it also runs on every push to `main`).
3. When it finishes, download the **Mysion-apk** artifact, unzip it, and install the `.apk` on your phone
   (allow "install unknown apps" when prompted).

If you change a secret, re-run the workflow so the new value is compiled in.

> Anything compiled into an APK can be extracted by someone determined. Use a token limited to Workers AI only,
> and rotate it if it leaks. For a public release, put a small Worker in front of Workers AI instead and ship
> only its URL.

## Develop on desktop

```bash
export CLOUDFLARE_ACCOUNT_ID=...   # read at runtime on desktop if not compiled in
export CLOUDFLARE_API_TOKEN=...
cargo run
```

## Layout

| Path | What |
|---|---|
| `src/app.rs` | egui UI: drawer, top bar, chat thread, composer, settings |
| `src/api.rs` | streaming Cloudflare Workers AI client (worker thread) + model list |
| `src/markdown.rs` | small Markdown renderer (headings, lists, quotes, code, bold/italic) |
| `src/theme.rs` | dark/light palettes |
| `src/store.rs` | chat history + settings saved as JSON in the app's private storage |
| `android/` | Gradle shell with `GameActivity` (proper soft keyboard + `adjustResize`) |
| `.github/workflows/android.yml` | builds `libmysion.so` with cargo-ndk, then the APK |

Edit `MODELS` in `src/api.rs` to change the model list.

## Notes
- Release APKs are signed with the debug key so they install straight from CI. Use your own keystore before publishing to Google Play.
- The "Copy" buttons are hidden on Android (egui has no clipboard there yet).
