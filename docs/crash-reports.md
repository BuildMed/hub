# Crash reports (Sentry)

The launcher's Tauri process reports panics and errors, its own and the UI's panics, to Sentry, in the project `buildmed/hub`. The code is in [`apps/hub/src-tauri/src/crash_reports.rs`](../apps/hub/src-tauri/src/crash_reports.rs).

## Turning it on

Reports are **off unless the build sets `BUILDMED_HUB_SENTRY_DSN`** (read with `option_env!`, like `BUILDMED_HUB_WORKER_URL`). A build without it starts no Sentry client and opens no connection for reports. So development builds, CI and forks send nothing unless someone sets the variable.

**A build that sets it still sends nothing until the player says yes to development reports** (`docs/decisions.md`, 2027-01-02). The same answer covers MedSim's reports and the hub's own. It counts from the moment it is given, and only while the one who gave it is signed in: a crash before it, or before the hub has read it at start, isn't even noted. Each report is made under one exact yes and goes out only while that one holds (`Reporter::send` in `crash_reports.rs`, the one way out). A no given in another open hub reaches this one within about half a minute, or a little over a minute on a slow connection.

| Build-time variable | Meaning |
|---|---|
| `BUILDMED_HUB_SENTRY_DSN` | The project's client key (`https://<key>@o….ingest.us.sentry.io/<project>`). Sentry calls it a public key: it can only send events, but it still stays out of the repo so builds don't report by default. A malformed value turns reports off, with a message on stderr. |
| `BUILDMED_HUB_SENTRY_ENVIRONMENT` | Optional. Defaults to `production` in release builds and `development` in debug builds. |

To build an installer that can report, set the DSN in the same shell as `BUILDMED_HUB_WORKER_URL` before `python -I scripts/build_installer.py` ([`docs/tracer-bullet.md`](tracer-bullet.md)).

## What it sends

**No text made at run time is sent.** The hub builds each report itself, field by field, from compile-time facts and a few numbers. A panic's message, and a log message with run-time arguments, are withheld, not cleaned up and sent: two rounds of redacting free text each left gaps.

| Report | What it holds |
|---|---|
| **Panic** (event) | Source file and line; never the message; the thread (`main`, `tokio-rt-worker` or `other`); stack frames: address, function name, source file, line |
| **UI panic** (event) | Source file and line, or that it was outside the UI's sources; never the message ("The webview", below) |
| **`log::error!`** (event and Sentry log) | Module, source file and line; the message only if it has no run-time arguments, otherwise "(message withheld: it has run-time text)" |
| **`log::warn!`** (breadcrumb and Sentry log), **`log::info!`** (breadcrumb) | The same |
| **Every event and Sentry log** | The time, release `buildmed-hub@<crate version>`, environment, OS name, OS version (numbers only, and only if the system gives one), and a random ID for the run |
| **Events only** (panics, UI panics and `log::error!`) | CPU architecture, and up to the last 50 breadcrumbs, if there are any and they can be read without waiting |
| **Panics, for symbols** | The hub's own executable as `buildmed-hub`: its load address, size and debug ID. No other loaded module |

- **Source files** are cut to the repo path for our crates (`crates/hub-engine/src/net.rs`) and to the bare file name for others.
- **Write log messages so they are useful:** a literal message is sent, one with `{}` isn't.
- **Build inputs must hold no personal data:** a literal can take in build-time values (`env!`, `concat!`), and those are sent.
- **Only the hub's own crates** (`buildmed_hub`, `hub_engine`) are logged. `reqwest`, `hyper`, `rustls` and `sentry`, which carry the reports, are ignored, so a failed report can't cause another.
- **No traces, sessions or metrics.** The hub has no transactions; adding them needs its own review, since they would need the SDK's client.

**How it is built:** `crash_reports.rs` uses the SDK's protocol types and HTTP transport only. It binds no client to the SDK's hub, so scopes, tags, extra data, users and `sentry::capture_*` calls lead nowhere, and the panic hook needs none of the hub's locks. Reporting starts only after the headless commands and the elevation check, which must open no network connection (ADR 0004). Reports go through the engine's rustls client (`hub_engine::report_client`): HTTPS only, the platform's certificate verifier, no redirects. A DSN that isn't `https` turns reports off at start.

**Deadlines:** the panicking thread reads the location and walks its own stack for raw frame addresses, without the backtrace crate's global lock. A helper thread looks up names, builds the report, queues it and flushes, and the panicking thread waits for it at most two seconds. Then the previous hook runs, and release builds abort (`panic = "abort"`). The limit covers the reporting, not the operating system's own unwinder or the previous hook. If the helper can't finish in time (a stalled connection, or another thread holding the backtrace lock), the report may be lost. The flush on exit has the same limit.

**What is lost** compared with sending redacted text: every panic message (`unwrap()`, `expect()` and `panic!` show only their location), the detail in formatted log messages (which file, product or error code), a log error's key-value data, runtime log targets, the names of other threads and loaded modules, the kernel's build string and Rust version, and the SDK's trace sampling. The location and stack trace say where a failure happened, not always why.

## Privacy

- User names, folders, machine names, credentials and product names can only reach a report through run-time text, and none is sent. `log!` key-value pairs aren't read, a `log` target is replaced by the static module path, and other modules' names aren't sent because they show what is installed.
- Tests check whole outgoing envelopes: planted values in panic text, thread names, `log` arguments, targets and attributes, tags, extra data, users and breadcrumbs must never appear.
- **IP address and location:** two settings on Sentry's `hub` project, both read back on 2026-12-21, keep them out. "Prevent Storing of IP Addresses" (`scrubIPAddresses`) drops the address. That alone still left a country, region and city worked out from it, so a data-scrubbing rule also removes `$user.geo` and everything under it. A test report sent afterwards had no address and no location, and neither had its log record. The tester licence promises this, so keep both settings on, and check a fresh report after changing the project's scrubbing rules.
- **The tester licence** covers the hub's crash reports from version `tester-2` (`docs/legal/tester-eula.md`, section 12). `tester-3`, approved by the owner on 2026-12-21, adds a paragraph on MedSim's crash reports and leaves the hub's as it was. **Under `tester-3`, a MedSim build that reports crashes may go to testers only if it includes the switch in its Settings that turns them off**, because the licence promises it. A change to what a report holds, or to who receives it, means checking that section first. Its "technical details of the running program" are the thread label, build ID and memory addresses; its "short fixed notes" are the breadcrumbs and log messages. The owner approved building a tester installer with reports on (2026-12-21, `docs/decisions.md`); sending it to testers is a separate decision, not made yet.

## Readable stack traces

Debug builds carry their debug info, so the SDK symbolicates frames on the machine: the test event (`HUB-1`, below) showed `buildmed_hub::crash_reports::test_panic` with its file and line, in-app frames marked.

Release builds put their line tables in a separate file (`debug = "line-tables-only"` in the workspace's `[profile.release]`). On Windows that's `target/release/buildmed_hub.pdb`, which the installer doesn't ship, so a tester's report arrives with bare addresses and Sentry names them from the uploaded `.pdb`. `strip = true` stays: with MSVC it leaves the `.pdb` in place.

1. **Build** on Windows, from the repo root: `python -I scripts/build_installer.py` (it needs 7-Zip). It runs `cargo tauri build` with rustc's `--remap-path-prefix`, so the home, Cargo, Rust and repo folders become `home`, `cargo`, `rust` and `hub`. Without that, the executables name Cargo's folder in every dependency's panic location.
2. **The check** then searches the hub, `hub-anchor.exe`, the UI files, the setup executable, and every file 7-Zip unpacks from that setup, the uninstaller included. Remapping only covers paths rustc writes, not those from a C compiler or a build script, so this check is the real guarantee. It reads each file as UTF-8, Windows-1252, and UTF-16 in both byte orders and at both alignments, in two layers:
   - **This machine's own values, whatever text they're in:** the home, Cargo, Rust and repo folders, the user name, the computer name, and each folder name on the way to those folders and the temp folder. This is what keeps the build machine out of what ships. Its limits: generic names (`GENERIC` in the script, such as `src`) are skipped, names under 8 characters count only as whole words (an accented letter continues a word, so one that touches a stray byte that reads as such a letter, with no sign of binary data near it, can be missed), names under 5 don't count among bytes that look compressed (chance alone spells most three-letter names there), names under 3 are skipped with a message, and text that is compressed or encoded inside a file isn't seen.
   - **The shape of a path, from any machine:** an absolute path (a drive or a network share, with either slash) to a source or build file. This is a second net for paths from elsewhere, such as a prebuilt library's; it knows a fixed list of file extensions, so it can miss some.

   **What it prints:** which value or pattern was found, how often, and the byte where the first one starts, never the text itself or a file name this repo didn't choose (those files are numbered in the order they're checked), since a build's output may be public. Look at that byte in the file to see it. Cargo's and Tauri's own output still names folders, so a public build log needs its own care.

   It also fails if the setup holds a `.pdb` or an executable names its `.pdb` by path (rustc has MSVC embed the bare `buildmed_hub.pdb`).

   **Before bundling**, `tauri.windows.conf.json` runs the check on the hub and the UI files, and refuses any build the script didn't start: Tauri doesn't say which executable it bundles, so a plain `cargo tauri build` always stops before making an installer. The script deletes the old outputs first, so an earlier build can't pass for this one. The marker it sets (`BUILDMED_HUB_INSTALLER_BUILD`) is a workflow guard against mistakes, not a security control: anyone can set it by hand.
3. **Keep** the installer, `BuildMed Hub.exe` and `buildmed_hub.pdb` together, outside every clone. The three belong to one build: a rebuild gets a new debug ID, and its `.pdb` can't name an older build's addresses.
4. **Upload** the `.pdb`, with `SENTRY_AUTH_TOKEN` in that shell only: `sentry debug-files upload --org buildmed --project hub <folder>/buildmed_hub.pdb`. Sentry matches it to reports by debug ID. Leave out `--include-sources`: the paths in the `.pdb` are the replaced ones, so there are no files to find. The `.pdb` itself still names the build machine's folders (the linker records its inputs), so it goes to Sentry's private project and nowhere public.

Checked on 2026-12-21 on the Windows build machine (Rust 1.100.1, x64, tauri-cli 2.13.1, no DSN set):

| | Before | After |
|---|---|---|
| `BuildMed Hub.exe` | 5,839,872 bytes | 5,831,168 bytes |
| `buildmed_hub.pdb` (not shipped) | 3,379,200 bytes, no line tables | 21,393,408 bytes |
| Setup executable | 3,249,370 bytes | 3,247,819 bytes |
| Build paths in the `.exe` | Cargo's folder, in over 260 source paths | none |

The unpacked installer holds no `.pdb`, the `.exe` and `.pdb` have the same debug ID, and Windows' DbgHelp turned addresses in the release `.exe` into function names, `hub\crates\hub-engine\src\…` files and lines. On 2026-12-22 a throwaway build that panicked on purpose, run without its `.pdb` nearby, arrived in Sentry with every frame named from the uploaded `.pdb`.

**In-app frames in release builds need two rules in Sentry.** The hub marks a frame as its own or not only if it has the function's name. A release build away from its `.pdb`, as on a tester's PC, has no names, so it leaves the mark out, and Sentry doesn't mark our frames by itself after naming them. These stack trace rules on Sentry's `hub` project do, for new events only:

```
stack.function:buildmed_hub::* +app
stack.function:hub_engine::* +app
```

Checked on 2026-12-22 with throwaway builds that panicked on purpose: 0 of 26 frames were in-app with the rules off, and 6 with them on (an earlier build). Keep both rules. A new crate of ours needs its own line there, as well as in `CRATES` in `crash_reports.rs`.

## The webview

The Leptos UI (WebAssembly) reports its panics through the Tauri process, with the same rule: no text made at run time. The UI's panic hook calls one command, `ui_panicked`, and then prints the whole panic to the webview's console, which stays on the machine.

**What crosses from the webview:** two small numbers, or nothing. They are the position of a file in a fixed list of the UI's sources and a line in it (`apps/hub/src/panic_place.rs`, compiled into both sides), taken from the panic's compile-time location. A panic in a dependency or the standard library sends nothing instead of a place.

**The webview isn't trusted:** the command takes no text. The Tauri process turns the numbers back into `apps/hub/src/<file>:<line>` only if this build's sources have that line, and ignores anything else. It reports each place once, and at most five places in one run of the hub, so a looping or hostile page can't flood Sentry. Reloading the page doesn't start the count again.

**What a UI panic report holds**, and nothing more (a test compares the whole event):

| Field | Value |
|---|---|
| Kind | The fixed text `UI panic`, level `fatal`, marked as not handled |
| Place | `apps/hub/src/<file>:<line>`, or the fixed text `outside the UI's sources`; also used to group reports |
| Thread label | `ui` |
| Time and report ID | When the Tauri process built the report, and a random ID for it |
| Every event's fields | Release, environment, platform (`native`), OS name and numeric version, CPU architecture, the random ID for the run (and a random span ID), and the last 50 breadcrumbs |

It has no message, stack trace or memory addresses: the UI's frames are WebAssembly offsets that the hub's symbols can't name. Section 12 of the tester licence covers all of it.

**Limits:** a crash of the webview's own process, a JavaScript error outside the UI's code, and a UI that never loads aren't reported.

**Why not the Sentry browser SDK:** it would need JavaScript, a wider CSP and a second set of privacy rules. `tauri-plugin-sentry` was looked at and not used: it calls itself experimental, injects the browser SDK into the webview, and its default features add a native minidump reporter.

## Dependencies

`sentry` 0.49.6 with default features off and `backtrace`, `contexts`, `debug-images`, `reqwest`, `rustls-no-provider` and `logs` on, and `backtrace` directly. Compared with the launcher before Sentry, these crates now ship (every release target, normal dependencies only; from `cargo tree -e normal,no-proc-macro`). Each one's licence text is in `licenses/THIRD-PARTY-NOTICES.txt`, generated by `python3 -I scripts/licences.py notices`; none needs more than that notice.

| Crate | Version | Licence | Pulled in by |
|---|---|---|---|
| sentry | 0.49.6 | MIT | the launcher |
| sentry-core | 0.49.6 | MIT | sentry |
| sentry-types | 0.49.6 | MIT | sentry-core |
| sentry-backtrace | 0.49.6 | MIT | sentry |
| sentry-contexts | 0.49.6 | MIT | sentry |
| sentry-debug-images | 0.49.6 | MIT | sentry |
| addr2line | 0.27.1 | Apache-2.0 OR MIT | backtrace |
| backtrace | 0.3.77 | MIT OR Apache-2.0 | the launcher, sentry-backtrace |
| chacha20 | 0.10.2 | MIT OR Apache-2.0 | rand |
| debugid | 0.8.0 | Apache-2.0 | sentry-types |
| findshlibs | 0.10.2 | MIT OR Apache-2.0 | sentry-debug-images |
| futures-sink | 0.3.34 | MIT OR Apache-2.0 | sentry's reqwest transport |
| getrandom | 0.4.4 | MIT OR Apache-2.0 | rand |
| gimli | 0.34.1 | MIT OR Apache-2.0 | addr2line |
| hex | 0.4.3 | MIT OR Apache-2.0 | sentry-types |
| hostname | 0.4.2 | MIT | sentry-contexts (never called) |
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

Verified on 2026-12-20 with a debug build on Linux (no display, so under `xvfb-run`, with `trunk serve` for the UI): a temporary debug-only trigger panicked a thread with "Sentry test error <timestamp>" through `crash_reports::init`'s real panic hook. Sentry received it as `HUB-1` ("panic: Sentry test error 1797813850"), with readable frames, `~` paths, release `buildmed-hub@0.1.0`, environment `development`, and no hostname or user. The trigger was then removed and the issue resolved. After the redaction rework (2026-12-21), the same check through the hub's own panic hook gave `HUB-2`, with the payload's `/home/<user>/…` and `C:\Users\<user>\…` paths sent as `<path>`, readable in-app frames and no user name anywhere in the event; it was resolved too. Both predate the current design, which sends no payload text. To repeat it, add a similar trigger locally, build with the DSN set, and run `sentry issue list buildmed/hub --period 1h`.
