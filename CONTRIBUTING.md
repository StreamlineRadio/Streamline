# Contributing to Streamline

Thanks for your interest in contributing. Read this guide before you open a PR.

Streamline is being rewritten from Electron to Tauri: a Rust audio engine with a Svelte 5 UI. The rewrite ships in increments, and each increment is a GitHub milestone (Inc 1 to Inc 4, then Release 1.0). New work goes into the Tauri app.

The setup, project structure and checks below are for the Tauri workspace. It lands in Inc 1, together with its CI. Anything that starts later is marked with its increment.

---

## Getting started

You need:

- [rustup](https://rustup.rs/). `rust-toolchain.toml` pins the Rust version (1.100.0, with rustfmt, clippy and the WASM target for modules), and rustup installs it the first time you run `cargo` in the repo
- The Tauri v2 system dependencies for your OS, see [Tauri's prerequisites](https://tauri.app/start/prerequisites/). On Linux you also need the ALSA, PipeWire and D-Bus headers: `libasound2-dev libpipewire-0.3-dev libspa-0.2-dev libdbus-1-dev` on Debian/Ubuntu, `alsa-lib-devel pipewire-devel dbus-devel` on Fedora
- On Linux, `clang` (the package of that name on Debian/Ubuntu and Fedora). The PipeWire bindings are generated with bindgen, which loads libclang and needs clang's own headers (`stdbool.h`, `stddef.h`). On Debian/Ubuntu those are in `libclang-common-NN-dev`, which `clang` pulls in. The `libclang1-NN` library that other packages pull in doesn't have them, so a machine can have libclang and still fail with `'stdbool.h' file not found`. If you can't install `clang`, set `BINDGEN_EXTRA_CLANG_ARGS=-I<gcc include dir>` as a fallback, for example `-I/usr/lib/gcc/x86_64-linux-gnu/15/include` on Ubuntu 26.04
- On Windows: the Microsoft C++ Build Tools with the "Desktop development with C++" workload, and Rust's default MSVC toolchain (`x86_64-pc-windows-msvc`). The WebView2 runtime ships with Windows 10 (1803 and later) and Windows 11. On machines without it, Tauri's Windows installer downloads the WebView2 bootstrapper and runs it
- CMake, which builds libopus for the Opus decoder and encoder: `cmake` on Debian/Ubuntu and Fedora, `brew install cmake` on macOS, and on Windows it comes with the C++ build tools workload (or install it from cmake.org)
- The Node version in `.nvmrc`. With [nvm](https://github.com/nvm-sh/nvm), run `nvm use` in the repo root
- pnpm 11 or later: `npm install -g pnpm`. The repo pins `pnpm@11.9.0` in `packageManager`
- cargo-deny: `cargo install --locked cargo-deny`
- Docker with Compose, for the streaming tests

Install the dependencies and start the app:

```bash
scripts/setup-worktree.sh
pnpm dev
```

`scripts/setup-worktree.sh` checks for cargo and pnpm (and on Linux for clang and the WebKitGTK, ALSA and PipeWire headers), installs the pnpm packages and fetches the Rust crates. Run it in every fresh clone or git worktree. It also runs husky, which sets `core.hooksPath` to the relative `.husky/_`, so every worktree runs the pre-commit hook from its own checkout.

`pnpm dev` starts the Tauri app with the Svelte UI.

---

## Project structure

From Inc 1, the repo looks like this:

| Path               | What's in it                                                                                                                                                      |
| ------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `apps/desktop/`    | The Tauri app (`src-tauri/`), the Svelte shell (`ui/`) and the WebDriver tests (`e2e/`)                                                                           |
| `crates/`          | The Rust crates: `core`, `db`, `audio`, `media`, `library`, `encode`, `stream`, `plugin-api`, `plugin-host`, `plugin-index` and `dev-inspect` (debug builds only) |
| `modules/`         | The built-in modules, one package per module. From Inc 2 they use the same plugin API as third-party plugins                                                      |
| `sdk/`             | The plugin SDKs for Rust and JS, the `streamline-plugin` CLI, CI templates and examples                                                                           |
| `dev/`, `scripts/` | The Docker Compose file for the test servers, the script that runs them, and a module for the tests of the plugin host                                            |
| `fixtures/`        | Test audio and a test plugin index                                                                                                                                |
| `docs/adr/`        | Architecture decision records                                                                                                                                     |
| `spikes/`          | Throwaway experiments that answer open questions. The results go into ADRs                                                                                        |
| `tools/`           | Build and dev tools, like the FFmpeg sidecar build                                                                                                                |
| `benches/`         | Benchmarks                                                                                                                                                        |

---

## Checks

From Inc 1, CI runs these on every PR, and all of them have to pass. Run them yourself before you push:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check

pnpm lint    # Prettier + ESLint
pnpm check   # svelte-check + tsc
pnpm test    # Vitest
pnpm audit
```

`cargo fmt --all` and `pnpm lint:fix` fix the formatting for you. Don't spend time on formatting by hand.

Code on the real-time audio path never locks, allocates, does I/O, logs or waits. Reviews check for this.

The lint rules live in `[workspace.lints]` in the root `Cargo.toml`, and every crate opts in with `[lints] workspace = true`. `unsafe` code is denied. Where it can't be avoided, put `#[allow(unsafe_code)]` on that item and a `// SAFETY:` comment on each `unsafe` block.

The UI talks to Rust through typed bindings in `apps/desktop/ui/src/lib/bindings.ts`, generated by tauri-specta from `apps/desktop/src-tauri/src/ipc.rs`. After you add or change a Tauri command, run `pnpm bindings` and commit the result. `pnpm bindings:check` fails when the committed bindings are stale.

The same goes for the types that plugins get for the interfaces of the app: `sdk/js/components/src/interfaces.ts` for TypeScript and `sdk/rust/src/interfaces.rs` for Rust. They come from the WIT files in `crates/plugin-api/wit/interfaces`, and `pnpm bindings` writes them too.

### Required checks

A PR into `main` needs these checks to pass before it can merge. The names are job names in `.github/workflows/`:

| Check                 | Workflow            |
| --------------------- | ------------------- |
| `Rust (Linux)`        | `rust.yml`          |
| `Rust (Windows)`      | `rust.yml`          |
| `UI checks`           | `ui.yml`            |
| `Supply chain (Rust)` | `supply-chain.yml`  |
| `Supply chain (JS)`   | `supply-chain.yml`  |
| `E2E (Linux)`         | `e2e.yml`           |
| `DCO sign-off`        | `pr-compliance.yml` |
| `PR title`            | `pr-compliance.yml` |
| `PR description`      | `pr-compliance.yml` |

`Rust (Linux)` and `Rust (Windows)` are closing jobs. Each one waits for the jobs of its platform (`Rust (Linux, tests)` and `Rust (Linux, release)`, and the same for Windows) and fails unless all of them succeeded, so a failing part still blocks the merge. A new job on one of these platforms goes into the `needs` of its closing job, because the ruleset doesn't know about it.

`Rust (macOS)` also runs on every PR, but it doesn't block a merge because GitHub often has no macOS runner free. It gets added to this list once that's reliable.

The smoke test runs in `E2E (Linux)`. The streaming tests run in `Rust (Linux)` and `E2E (Linux)`.

`Linux bundle` (`linux-bundle.yml`) builds [the AppImage for testing](./docs/linux-appimage.md) and tries it on clean systems. It only runs on PRs that change the packaging, so it isn't in the list.

The same list is in the `main` ruleset on GitHub. If you rename or remove one of these jobs, or add a path filter to its workflow, change the ruleset too. Otherwise PRs wait for a check that never reports.

### UI text

Every user-facing string comes from a Paraglide message. The shell keeps its messages in `apps/desktop/ui/messages/` and the component library in `sdk/js/components/messages/`, one JSON file per language. `pnpm compile` turns them into `src/paraglide/` (git-ignored); `pnpm dev`, `pnpm build`, `pnpm check` and `pnpm test` run it for you. Use a message in a component with `import { m } from './paraglide/messages.js'` and `{m.some_key()}`.

`pnpm lint` fails on hard-coded text in `.svelte` files: text in the markup, string values of `alt`, `aria-description`, `aria-label`, `eyebrow`, `label`, `message`, `placeholder` and `title`, string literals in `{...}` in those places (also in a `+` concatenation), and string defaults for those props in `$props()`. It also checks a `const text = $derived(...)` that the markup shows as `{text}` or in one of those attributes: a literal with a word in it (two letters in a row) is reported. Values that go elsewhere, like `class={classes}` or `id={inputId}`, and symbols like `v${version}` or `${value}%` pass. Text that must stay as it is, like a product name or a file extension, gets the standard HTML attribute `translate="no"` on the element that shows it or an ancestor. Don't use `eslint-disable` for it.

The lint doesn't see text built anywhere else: `$derived.by`, `.ts` and `.svelte.ts` files, `{@render}` and `{@const}`. Reviewers check those by hand.

### Test servers

The streaming tests use local test servers in Docker: Icecast and a Shoutcast DNAS 2.

```bash
pnpm test-servers:up            # start them and print the URLs
pnpm test-servers:up icecast    # start only this one
pnpm test-servers:down          # stop and remove them
```

The script also has `status` and `env` subcommands (`pnpm test-servers status`). Every checkout gets its own Compose project on free ports, so it doesn't clash with servers you already run. The passwords are dummies. Tests that need the servers are skipped on your machine when the servers are down. In CI they fail instead.

The DNAS is closed source, and the image we use was last built in 2021. That's why it's pinned to a digest and runs without rights, with a read-only file system and without internet. It only comes for amd64. Its settings are in `dev/shoutcast.conf`. A source can use any stream number, so give every test a number of its own.

In a Rust test, get the server from the `streamline-test-servers` dev crate (`icecast()` or `shoutcast()`) and return early when it's `None`:

```rust
let Some(icecast) = streamline_test_servers::icecast() else {
    return;
};
```

`STREAMLINE_TEST_SERVERS=required` turns the skip into a failure. CI sets it on Linux.

---

## Driving the app from an agent

Debug builds include the bridge plugin of the [Tauri MCP server](https://github.com/hypothesi/mcp-server-tauri). With the server registered, an agent can take screenshots of the running app, find elements by selector, click, type, read the DOM and run JS in the main window. Release builds don't include the plugin.

Register the server for this repo once. For Claude Code, from the repo root:

```bash
claude mcp add --scope project tauri -- npx -y @hypothesi/tauri-mcp-server@0.13.3
```

That writes `.mcp.json` in the repo root. Git ignores the file, so it stays on your machine. Keep the exact version in the entry: `npx -y` runs whatever a range resolves to, with your user rights. Bump it together with `tauri-plugin-mcp-bridge` in `apps/desktop/src-tauri/Cargo.toml`.

The server puts two helper scripts into the page as inline `<script>` elements, and the app's CSP blocks inline scripts. Under `pnpm dev` the page comes from the Vite dev server, which has no CSP. A debug build with its UI built in (`tauri build --debug`, what the e2e tests use) serves it under the release CSP, so debug builds add the SHA-256 hashes of those two scripts to `script-src` (`MCP_HELPER_SCRIPT_HASHES` in `apps/desktop/src-tauri/src/plugins.rs`). The release CSP in `tauri.conf.json` doesn't change, and release builds don't have the hashes. When you bump the server version, the hashes change too, and the tools fail with "Resolve-ref helper was not available" until you update them. Print the new ones and put them in the constant, in the test in `security_tests.rs`, and the first one in `release_has_no_debug_bridges.rs`:

```bash
dir=$(mktemp -d) && npm pack @hypothesi/tauri-mcp-server@<version> --pack-destination "$dir"
for file in resolve-ref.js aria-api.bundle.js; do
  tar -xzOf "$dir"/*.tgz "package/dist/driver/scripts/$file" | openssl dgst -sha256 -binary | base64
done
```

Then start the app with `pnpm dev` and ask the agent to connect (the `driver_session` tool, action `start`). The plugin listens on 127.0.0.1, from port 9223 up. It has no authentication: any process or user on the machine can connect and run JS in the main window. Web pages can't, because the plugin refuses browser origins. Don't forward the port, and don't run debug builds with a real stream password on a shared machine.

When an agent starts the app on your screen, it sets `STREAMLINE_START_IN_BACKGROUND=1` (`STREAMLINE_START_IN_BACKGROUND=1 pnpm dev`). Click-throughs always set it. An agent that starts the app for you to test by hand doesn't. Only debug builds read the variable, release builds ignore it. With it, the window opens behind the active window and the focus stays where it is, so what you type doesn't end up in the app. On KWin the taskbar entry asks for attention until you click it. The window is deliberately not minimized: WebKitGTK throttles the timers of a minimized page, stops `requestAnimationFrame`, so the meters stop, and doesn't answer WebDriver screenshots. This is tested on Linux with X11 and KWin.

Native dialogs still take the focus when they open, also with the variable set: the file picker (`pick_files`) and the quit dialog the app shows itself when the webview can't show its own.

The plugin only drives the webview. For what is specific to Streamline (the store dump, fixtures and fault injection), use the dev-inspect bridge in `crates/dev-inspect`.

### WebDriver tests

`apps/desktop/e2e` holds tests that start the real debug app under [tauri-driver](https://v2.tauri.app/develop/tests/webdriver/), click through its window over WebDriver and call the dev-inspect bridge on the same run. They run in CI on Linux. macOS has no WebDriver for WKWebView. Windows needs an `msedgedriver` that matches the installed WebView2, and CI doesn't run there yet.

On Linux you need `tauri-driver` (`cargo install tauri-driver --locked`), `WebKitWebDriver` (the `webkitgtk-webdriver` package on Ubuntu 26.04, `webkit2gtk-driver` on older ones, which has to match your `libwebkit2gtk-4.1`) and a display. The tests open a real window, so run them on a virtual one, not on your own screen: `xvfb-run --auto-servernum pnpm e2e` (this needs `xdotool` as well), or with a nested compositor, `kwin_wayland --virtual --xwayland --socket <name>` and `WAYLAND_DISPLAY=<name> pnpm e2e`. `open-list.e2e.ts` starts an `Xvfb` of its own for a real mouse, so it needs `xvfb` and `xdotool` with both.

`pnpm e2e` builds the app first (`tauri build --debug --no-bundle`, so the UI is in the binary and not loaded from the dev server) and then runs every `apps/desktop/e2e/src/*.e2e.ts`. `startApp()` gives you a fresh data folder, the window as `app.ui` and the bridge as `app.inspect`:

```ts
const app = await startApp();
await app.ui.click('#some-button');
const version = await app.inspect.call('rpc', { command: 'app_version' });
await app.stop();
```

`startApp({ environment })` adds environment variables for the app, on top of the ones of the test process. `STREAMLINE_DATA_DIR` always stays the run's own folder. `startApp()` also sets `STREAMLINE_START_IN_BACKGROUND=1`, unless the test process or `environment` sets it.

`smoke.e2e.ts` is the smoke test. It starts the app with `STREAMLINE_AUDIO_BACKEND=null` (no audio device) and checks that the shell shows, a fixture lands in the test library, the deck plays that fixture (state goes to playing and the position moves), a setting changed over IPC reaches the store and the store keeps getting health frames without a warning. It runs in the `E2E (Linux)` job with the other WebDriver tests.

`module-ui.e2e.ts` opens the web UI of two modules in the app. Their sources are in `apps/desktop/e2e/modules`. One behaves, the other one (`hostile.ts`) tries to get out of its frame. If you find another way out, add it there.

`stream.e2e.ts` and `onair-hold.e2e.ts` run a real encoder in the app and stream it to the Icecast test server. While a listener hears the mount, they stall the main thread and the DB writer for 10 s, slow the sink down, and keep the quit dialog open for 60 s while the app is on air. They need `pnpm test-servers:up`. Without the servers they skip. With `STREAMLINE_TEST_SERVERS=required`, as in CI, they fail. They run side by side with `clock-fault.e2e.ts`, `encoder-password.e2e.ts` and the `encoders*.e2e.ts` files, which stream too, and the server takes 10 sources at a time. One of the Rust streaming tests fills the server, so don't run those at the same moment: the streams of the e2e would be refused. A suite stores the stream password the way the window does and deletes it again, from the OS keychain too, as soon as the stream is live.

`clock-fault.e2e.ts` takes the output device away while it is the engine's clock and the app is on air. It checks that the engine goes on with the timer, that the Local Output says the device is missing, and that the app plays on the device again once it is back. A deck plays a sine all the while. At the end the test decodes what a listener heard and looks for gaps and jumps in it (`tone-breaks.ts`, which has its own tests in `tone-breaks.e2e.ts`). The device comes from a PipeWire that the test starts itself (`sound-server.ts`), in a folder of its own and without access to sound cards, so you hear nothing and your own sound server isn't touched. It needs the Icecast test server and the packages `pipewire` and `wireplumber`. Without them it skips, and with `STREAMLINE_TEST_SERVERS=required` it fails. Without real-time priority the engine can render a block too late, and then that block is silence in the stream. The test allows the ones that the app counted, at most 15 in a row (80 ms) and 1 s in all. A block that is missing without being counted shifts the sine, and then the test fails.

---

## Submitting changes

`main` is protected, so you can't push to it. All changes go through a pull request. Every PR is squash-merged, so your branch ends up as one commit on `main`.

- Branch off `main` and open a PR. You don't need an issue first. If there is one, put `Closes #123` in the description
- Say what changed and why in the description. For UI changes, add the steps to test them
- Add tests where it makes sense, and update the docs
- A PR merges once the [required checks](#required-checks) pass and it passed code review. UI changes also get tested by hand in the app before they merge

### PR titles must follow Conventional Commits

Every PR is squashed into one commit, and the PR title becomes that commit's message. The changelog is built from it. So the PR title has to follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/), not your individual commits:

```text
feat: add crossfade support
fix(ipc): handle null device on reconnect
chore!: drop support for Node 22
```

Allowed types: `feat`, `fix`, `chore`, `docs`, `style`, `refactor`, `test`, `build`, `ci`, `perf`, `revert`. A CI check enforces this on the PR title.

The commit messages on your branch don't need this format. They're dropped when the PR is squashed, so commit in whatever way helps you work. They do still need a DCO sign-off, see below.

---

## Writing plugins

From Inc 2, every module in Streamline is a plugin, built-ins included. They all use the same plugin API. A third-party plugin can do what a built-in module does: there are no permissions per plugin, so installing one is at your own risk.

- A plugin is a `.slplugin` package. It holds a `manifest.toml`, the module logic compiled to WASM, a web UI bundle if the module has a window, and from Inc 4 an optional `signature.minisig`.
- [docs/plugins/getting-started.md](docs/plugins/getting-started.md) shows how to make a plugin with the `streamline-plugin` CLI, from a new project to a package.
- [docs/plugins/manifest.md](docs/plugins/manifest.md) describes the settings of a manifest and `hostApi`.
- [docs/plugins/rust-sdk.md](docs/plugins/rust-sdk.md) shows how to write the logic in Rust, with `sdk/examples/hello-module` and `sdk/examples/song-list` to start from.
- [docs/plugins/js-sdk.md](docs/plugins/js-sdk.md) shows how to write the web UI in Svelte, with `sdk/examples/hello-window` to start from.
- Inc 4 adds a template repo, plugin signing, index repos to publish plugins in, and the SDK docs on the wiki.
- [Licensing](#licensing) explains what this means for plugin authors.

---

## Licensing

Streamline is dual-licensed:

- **AGPLv3** (default): free for everyone. Use it, modify it, share it. If you build something on top of Streamline and distribute it, your changes must also be open source under AGPLv3.
- **Commercial license**: for when someone makes money with Streamline but can't or doesn't want to comply with AGPLv3. For example closed-source integrations, OEM bundling, or internal modifications at a commercial radio station.

The idea behind this: Streamline isn't about getting money out of hobbyists or open-source projects. AGPLv3 covers those for free. The commercial license is meant for situations where someone profits from this project. Then it's fair to get something back for the work that went into it.

For plugin authors: plugins that only use the public plugin API aren't considered derivatives and don't need a commercial license. Plugins that fork or bundle Streamline internals are derivatives. They have to comply with AGPLv3 or get a commercial license.

---

## Developer Certificate of Origin (DCO)

Streamline is dual-licensed, so every contribution needs a DCO sign-off. The sign-off gives the project the right to include your contribution under both the AGPLv3 and the commercial license terms.

Add a `Signed-off-by` line to every commit:

```bash
git commit -s -m "your commit message"
```

This adds:

```
Signed-off-by: Your Name <your@email.com>
```

By adding `Signed-off-by` to a commit, you make two commitments:

1. You certify the contribution is your own work, or that you have the right to submit it (per [DCO 1.1](https://developercertificate.org/)).
2. You grant the project owner the right to use your contribution under the commercial license terms, in addition to AGPLv3. This is required because Streamline is dual-licensed.

**PRs with unsigned commits won't be merged.**

---

## AI contributions

You can use AI tools to help write code. The rules:

- Say in your PR description that you used AI. Describe what you wrote yourself and what the AI generated or helped a lot with.
- No fully automated submissions. A human has to review, understand and test the code in every PR. A PR that's entirely AI-generated, with no real human involvement, gets closed.
- You're responsible for everything you submit, no matter how it was made. If the AI wrote something wrong, insecure or out of line with the project, it's on you to catch that before you open the PR.
