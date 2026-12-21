# Crash reports (Sentry)

The launcher's Tauri process reports panics and errors to Sentry, in the project `buildmed/hub`. The code is in [`apps/hub/src-tauri/src/crash_reports.rs`](../apps/hub/src-tauri/src/crash_reports.rs).

## Turning it on

Reports are **off unless the build sets `BUILDMED_HUB_SENTRY_DSN`** (read with `option_env!`, like `BUILDMED_HUB_WORKER_URL`). A build without it starts no Sentry client and opens no connection for reports. So development builds, CI and forks send nothing unless someone sets the variable.

| Build-time variable | Meaning |
|---|---|
| `BUILDMED_HUB_SENTRY_DSN` | The project's client key (`https://<key>@o….ingest.us.sentry.io/<project>`). Sentry calls it a public key: it can only send events, but it still stays out of the repo so builds don't report by default. A malformed value turns reports off, with a message on stderr. |
| `BUILDMED_HUB_SENTRY_ENVIRONMENT` | Optional. Defaults to `production` in release builds and `development` in debug builds. |

To build an installer that reports, set the DSN in the same shell as `BUILDMED_HUB_WORKER_URL` before `cargo tauri build` ([`docs/tracer-bullet.md`](tracer-bullet.md)).

## What it sends

- **Panics** in the Tauri process, with a stack trace (the `panic` integration). Release builds use `panic = "abort"`; the hook still runs and sends the report, waiting up to two seconds, before the process stops.
- **`log` records:** `error!` becomes an event and a Sentry log; `warn!` a breadcrumb and a Sentry log; `info!` a breadcrumb only. The hub doesn't use `tracing`, so there is no tracing integration.
- **Release** `buildmed-hub@<crate version>`, the **environment**, the OS name and version, the CPU architecture and the Rust version.
- **Traces:** the sample rate is 1.0 in debug builds and 0.1 in release builds. The hub starts no transactions yet, so nothing is traced today.

It doesn't send release-health sessions or metrics (those crate features are off), and it starts only after the headless commands and the elevation check, which must open no network connection (ADR 0004). Reports go through the engine's rustls client (`hub_engine::report_client`): HTTPS only, the platform's certificate verifier, no redirects, so the launcher keeps one TLS stack.

## Privacy

- `send_default_pii` is off: no IP address, user or request data from the SDK.
- The machine's hostname is never sent: `server_name` is fixed to `buildmed-hub`, and `before_send` clears it, along with `user` and `request`. Logs lose `server.address` and any `user.*` attribute.
- **Paths are scrubbed** in every string of an event or log (messages, exception values, frame paths, the loaded-module list, breadcrumbs, extra data): the user's home folder (`USERPROFILE` or `HOME`) becomes `~`, and the name in any `/home/<name>`, `/Users/<name>`, `\Users\<name>` or `/root` path becomes `<user>`, which also covers the build machine's paths in frames. An event that can't be scrubbed is dropped, not sent.
- **One setting on Sentry's side:** Sentry derives a rough location (country and city) from the connection's IP address even with `send_default_pii` off. Turning on "Prevent Storing of IP Addresses" in the project's Security & Privacy settings stops that; it is the owner's call, since it is an account setting.
- **The tester licence (`docs/legal/tester-eula.md`, `tester-1`) says nothing about diagnostic data.** Before installers that report go to testers, the owner should approve wording that says the hub sends crash and error reports (what is in them, and that they hold no name, user folder or machine name), as a new licence version. Until then, build tester installers without the DSN, or accept the gap explicitly.

## Readable stack traces

Debug builds carry their debug info, so the SDK symbolicates frames on the machine: the test event (`HUB-1`, below) showed `buildmed_hub::crash_reports::test_panic` with its file and line, in-app frames marked.

Release builds are built with `strip = true` and `debug = 0` (the workspace's `[profile.release]`), so their frames arrive as bare addresses. To make them readable without growing the shipped `.exe`:

1. Build releases with line tables in a separate file: `[profile.release] debug = "line-tables-only"` and `split-debuginfo = "packed"`. On Windows (MSVC) the debug info goes into a `.pdb` beside the `.exe`, which the NSIS installer doesn't ship. Check that `strip = true` still leaves the `.pdb` on the toolchain that builds releases before relying on it.
2. After the build, upload the debug files from the build machine: `sentry debug-files upload --org buildmed --project hub --include-sources target/release/` (or `target/<triple>/release/`), with `SENTRY_AUTH_TOKEN` in that shell only. Sentry matches them to reports by debug ID.
3. Keep the `.pdb` with the release's build output (it is in `.gitignore`), so a later upload is possible.

This isn't wired in yet: there is no release workflow in CI, releases are built by hand, and the profile change needs checking on the Windows build machine first.

## The webview

The Leptos UI (WebAssembly) isn't covered. Its panics go to the webview's console (`console_error_panic_hook`). A clean follow-up is a small Tauri command the UI's panic hook calls with the message, which the Tauri process reports through this same client and scrubbing; the Sentry browser SDK would need JavaScript, a wider CSP and a second set of privacy rules. `tauri-plugin-sentry` was looked at and not used: it calls itself experimental, injects the browser SDK into the webview, and its default features add a native minidump reporter.

## Checking it end to end

Verified on 2026-12-20 with a debug build on Linux (no display, so under `xvfb-run`, with `trunk serve` for the UI): a temporary debug-only trigger panicked a thread with "Sentry test error <timestamp>" through `crash_reports::init`'s real panic hook. Sentry received it as `HUB-1` ("panic: Sentry test error 1797813850"), with readable frames, `~` paths, release `buildmed-hub@0.1.0`, environment `development`, and no hostname or user. The trigger was then removed and the issue resolved. To repeat it, add a similar trigger locally, build with the DSN set, and run `sentry issue list buildmed/hub --query "Sentry test error" --period 1h`.
