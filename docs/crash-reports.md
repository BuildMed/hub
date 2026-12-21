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

- **Panics** in the Tauri process, with a stack trace. The hub installs its own panic hook (`report_panic`) instead of the SDK's panic integration: it captures the panic, waits at most two seconds for it to go, then chains to the previous hook. Release builds use `panic = "abort"`; the process aborts after that.
- **`log` records from the hub's own crates only** (`buildmed_hub`, `hub_engine`): `error!` becomes an event and a Sentry log; `warn!` a breadcrumb and a Sentry log; `info!` a breadcrumb only. Every other target is ignored, in particular `reqwest`, `hyper`, `rustls` and `sentry`, which carry the reports: a failed report (an untrusted certificate, say) can't cause another one. The hub doesn't use `tracing`, so there is no tracing integration.
- **Release** `buildmed-hub@<crate version>`, the **environment**, the OS name and version, the CPU architecture and the Rust version.
- **Traces:** the sample rate is 1.0 in debug builds and 0.1 in release builds. The hub starts no transactions yet, so nothing is traced today.

It doesn't send release-health sessions or metrics (those crate features are off), and it starts only after the headless commands and the elevation check, which must open no network connection (ADR 0004). Reports go through the engine's rustls client (`hub_engine::report_client`): HTTPS only, the platform's certificate verifier, no redirects, so the launcher keeps one TLS stack. A DSN that isn't `https` turns reports off at start, since that client couldn't deliver them.

**Deadlines:** the SDK's own flush queues its request with a blocking send before its timeout starts, so with a full queue and a stalled endpoint it can take longer than asked. The hub flushes on a helper thread and waits for it at most two seconds (`flush_within`), on exit, when the guard drops and after a panic.

## Privacy

Everything sent goes through `crash_reports/redact.rs` (`before_send` and `before_send_log`). An event or log that can't be redacted is dropped, not sent.

- `send_default_pii` is off: no IP address, user or request data from the SDK. `server_name` is fixed to `buildmed-hub`, so the machine's hostname is never read into a report.
- **Dropped outright:** the event's `user`, `request`, `server_name`, `extra`, `tags` and `modules`; every `data` map (breadcrumbs, mechanisms); frame variables, source lines and absolute frame paths (`abs_path`); contexts other than `os`, `device`, `rust`, `trace` and the log integration's target and line (its key-value attributes go); log attributes other than the SDK's, the OS name and version, and the logger's target, module, file and line (so `user.*`, `server.address` and any key-value pair on a `log!` call go).
- **Every string left:** each absolute path becomes `<path>`, whole: Windows drive paths (`C:\…`, `C:/…`), UNC and device paths (`\\host\share`, `\\?\…`), escaped ones (`C:\\Users\\…`), Unix and macOS paths, `~/…` and `file:` URLs. A user-name component after `Users`, `home` or `Profiles` runs to the next separator, spaces included, so `Bob Smith` goes whole. URL user info and query strings, email addresses, and this machine's home folder, user name and machine name (wherever they appear) are replaced. File names in frames and debug images are cut to their last component (`buildmed-hub.exe`, `library.rs`).
- **Free text** (event messages, exception values such as panic payloads, breadcrumb messages, log bodies) also loses `Bearer` and `Basic` credentials, the values of `key=value`, `key: value`, `"key": "value"` and `--key value` pairs whose key looks secret (token, secret, password, auth, cookie, session, credential, signature, licence, private, key), tester keys, and runs of 32 or more letters and digits (API keys, hashes, base64).
- Tests in `crash_reports.rs` run the real client options against a transport that keeps each envelope's bytes, and check that none of these reach the wire; `redact.rs` has a test per path and credential form.
- **One setting on Sentry's side:** Sentry derives a rough location (country and city) from the connection's IP address even with `send_default_pii` off. Turning on "Prevent Storing of IP Addresses" in the project's Security & Privacy settings stops that; it is the owner's call, since it is an account setting.
- **The tester licence (`docs/legal/tester-eula.md`, `tester-1`) says nothing about diagnostic data.** Before installers that report go to testers, the owner should approve wording that says the hub sends crash and error reports (what is in them, and that they hold no name, user folder or machine name), as a new licence version. Until then, build tester installers without the DSN.

## Readable stack traces

Debug builds carry their debug info, so the SDK symbolicates frames on the machine: the test event (`HUB-1`, below) showed `buildmed_hub::crash_reports::test_panic` with its file and line, in-app frames marked.

Release builds are built with `strip = true` and `debug = 0` (the workspace's `[profile.release]`), so their frames arrive as bare addresses. To make them readable without growing the shipped `.exe`:

1. Build releases with line tables in a separate file: `[profile.release] debug = "line-tables-only"` and `split-debuginfo = "packed"`. On Windows (MSVC) the debug info goes into a `.pdb` beside the `.exe`, which the NSIS installer doesn't ship. Check that `strip = true` still leaves the `.pdb` on the toolchain that builds releases before relying on it.
2. After the build, upload the debug files from the build machine: `sentry debug-files upload --org buildmed --project hub --include-sources target/release/` (or `target/<triple>/release/`), with `SENTRY_AUTH_TOKEN` in that shell only. Sentry matches them to reports by debug ID.
3. Keep the `.pdb` with the release's build output (it is in `.gitignore`), so a later upload is possible.

This isn't wired in yet: there is no release workflow in CI, releases are built by hand, and the profile change needs checking on the Windows build machine first.

## The webview

The Leptos UI (WebAssembly) isn't covered. Its panics go to the webview's console (`console_error_panic_hook`). A clean follow-up is a small Tauri command the UI's panic hook calls with the message, which the Tauri process reports through this same client and scrubbing; the Sentry browser SDK would need JavaScript, a wider CSP and a second set of privacy rules. `tauri-plugin-sentry` was looked at and not used: it calls itself experimental, injects the browser SDK into the webview, and its default features add a native minidump reporter.

## Dependencies

`sentry` 0.49.6 with default features off and `backtrace`, `contexts`, `debug-images`, `panic`, `reqwest`, `rustls-no-provider`, `log` and `logs` on. Compared with the launcher before Sentry, these crates now ship (every release target, normal dependencies only; from `cargo tree -e normal,no-proc-macro`). Each one's licence text is in `licenses/THIRD-PARTY-NOTICES.txt`, generated by `python3 -I scripts/licences.py notices`; none needs more than that notice.

| Crate | Version | Licence | Pulled in by |
|---|---|---|---|
| sentry | 0.49.6 | MIT | the launcher |
| sentry-core | 0.49.6 | MIT | sentry |
| sentry-types | 0.49.6 | MIT | sentry-core |
| sentry-backtrace | 0.49.6 | MIT | sentry |
| sentry-contexts | 0.49.6 | MIT | sentry |
| sentry-debug-images | 0.49.6 | MIT | sentry |
| sentry-log | 0.49.6 | MIT | sentry |
| sentry-panic | 0.49.6 | MIT | sentry |
| addr2line | 0.27.1 | Apache-2.0 OR MIT | backtrace |
| backtrace | 0.3.77 | MIT OR Apache-2.0 | sentry-backtrace |
| chacha20 | 0.10.2 | MIT OR Apache-2.0 | rand |
| debugid | 0.8.0 | Apache-2.0 | sentry-types |
| findshlibs | 0.10.2 | MIT OR Apache-2.0 | sentry-debug-images |
| futures-sink | 0.3.34 | MIT OR Apache-2.0 | sentry's reqwest transport |
| getrandom | 0.4.4 | MIT OR Apache-2.0 | rand |
| gimli | 0.34.1 | MIT OR Apache-2.0 | addr2line |
| hex | 0.4.3 | MIT OR Apache-2.0 | sentry-types |
| hostname | 0.4.2 | MIT | sentry-contexts (not sent: `server_name` is fixed) |
| httpdate | 1.0.4 | MIT OR Apache-2.0 | sentry |
| lazy_static | 1.5.1 | MIT OR Apache-2.0 | findshlibs |
| object | 0.40.0 | Apache-2.0 OR MIT | backtrace |
| os_info | 3.15.0 | MIT | sentry-contexts |
| rand | 0.10.5 | MIT OR Apache-2.0 | sentry-core |
| rand_core | 0.10.1 | MIT OR Apache-2.0 | rand |
| rustc-demangle | 0.1.28 | MIT OR Apache-2.0 | backtrace |
| uname | 0.1.1 | MIT OR Apache-2.0 | sentry-contexts (Linux, macOS) |
| winapi | 0.3.9 | MIT OR Apache-2.0 | findshlibs (Windows) |

## Checking it end to end

Verified on 2026-12-20 with a debug build on Linux (no display, so under `xvfb-run`, with `trunk serve` for the UI): a temporary debug-only trigger panicked a thread with "Sentry test error <timestamp>" through `crash_reports::init`'s real panic hook. Sentry received it as `HUB-1` ("panic: Sentry test error 1797813850"), with readable frames, `~` paths, release `buildmed-hub@0.1.0`, environment `development`, and no hostname or user. The trigger was then removed and the issue resolved. After the redaction rework (2026-12-21), the same check through the hub's own panic hook gave `HUB-2`, with the payload's `/home/<user>/…` and `C:\Users\<user>\…` paths sent as `<path>`, readable in-app frames and no user name anywhere in the event; it was resolved too. To repeat it, add a similar trigger locally, build with the DSN set, and run `sentry issue list buildmed/hub --query "Sentry test error" --period 1h`.
