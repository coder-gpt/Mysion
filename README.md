# Mysion

An AI chat app written in Rust with [egui](https://github.com/emilk/egui), for **Android** (and desktop for development).
It talks to [Cloudflare Workers AI](https://developers.cloudflare.com/workers-ai/) with streaming replies.
The look blends Grok's near-black minimalism, ChatGPT's history drawer and centered thread, and Claude's warm coral accent.

## Get the Android APK (GitHub Actions)

The Cloudflare keys are **not** entered in the app. They are compiled in at build time from repository secrets.

1. In this repo: **Settings -> Secrets and variables -> Actions -> New repository secret**, then add:
   - `CLOUDFLARE_ACCOUNT_ID` - Cloudflare dashboard -> AI -> Workers AI (right sidebar)
   - `CLOUDFLARE_API_TOKEN` - an API token with the **Workers AI** permission
   - `BASE64_KEY` - your signing keystore, base64-encoded (see below)
   - `BASE64_KEY_PASSWORD` - the keystore password (used for the store and the key)
   - `KEY_ALIAS` - optional, defaults to `mysion`
2. Go to **Actions -> Build Android APK -> Run workflow** (it also runs on every push to `main`).
3. When it finishes, download the **Mysion-apk** artifact, unzip it, and install the `.apk` on your phone
   (allow "install unknown apps" when prompted).

### Create the signing key (once)

```bash
keytool -genkeypair -v -keystore mysion.jks -alias mysion -keyalg RSA -keysize 2048 -validity 10000 \
  -storepass YOUR_PASSWORD -keypass YOUR_PASSWORD -dname "CN=Mysion"
base64 -w0 mysion.jks      # paste the output into the BASE64_KEY secret (macOS: base64 -i mysion.jks)
```

Keep `mysion.jks` and the password safe and never commit them: updates must be signed with the same key.

If you change a secret, re-run the workflow so the new value is compiled in.

> Anything compiled into an APK can be extracted by someone determined. Use a token limited to Workers AI only,
> and rotate it if it leaks. For a public release, put a small Worker in front of Workers AI instead and ship
> only its URL.

## Google sign-in (optional)

Without this the login screen still works with **Continue as guest**.

1. Google Cloud Console -> create a project -> *APIs & Services -> OAuth consent screen* (External, add yourself as a test user).
2. *Credentials -> Create OAuth client ID -> **Web application*** -> copy its Client ID.
3. *Credentials -> Create OAuth client ID -> **Android***: package `dev.mysion.app`, SHA-1 of your signing key:
   `keytool -list -v -keystore ~/mysion.jks -alias mysion` (use the SHA-1 line).
4. Add a GitHub secret **`GOOGLE_CLIENT_ID`** with the *Web* client ID and re-run the workflow.

Accounts only separate chats and memories per Google account on the device; nothing is synced to a server.

## Features

- Attach photos, videos and files with the **+** button. The AI reads images and files, sees 4 frames of a video, and can edit pictures.
- Memory: the AI saves/forgets/recalls facts itself; manage them under **Memory**.
- Image generation (20/month) and video generation (5/month); counted on the device, refunded if a job fails.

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
- If `BASE64_KEY` isn't set, the APK falls back to the debug key (still installable, not for Google Play).
- The "Copy" buttons are hidden on Android (egui has no clipboard there yet).
