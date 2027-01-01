# Tracer bullet runbook (#19)

Milestone 1's end-to-end test, for the chief of staff: publish the Hub Test App to R2 with the real release key, serve it through the deployed Worker, and on a Windows 11 PC (Andor, `D:\src\buildmed-hub`) install the hub with one UAC prompt, then install and launch the test app with no further prompt. Then check that a tampered chunk and a tampered release record are refused. It holds no secret; every key, token and password stays where `AGENTS.md` and `docs/keys.md` say.

| Machine | What runs there |
|---|---|
| Linux PC | Signing and upload (`hub-publish`; the release key and its password live there), the Worker deploy, tester keys |
| Andor (Windows 11) | Building the test app and the installer, and the test itself |

The order matters: the tamper tests (part E) run **before** the clean install (part F), because a product already installed isn't downloaded again.

## A. The Worker

Deploy it with `worker/DEPLOY.md`, steps 1–7. At the end you have:
- the address, `W=https://dl.buildmed.org`;
- a tester key for this test, in a file on the Linux PC (`~/andor.key.txt`), made with `tester-keys.py --api` and written to KV.

## B. Build the Hub Test App on Andor

In Git Bash at `D:\src\buildmed-hub`, on the commit being tested:

```sh
git fetch origin && git switch --detach <commit>
cargo build -p hub-test-app --release --locked
bash scripts/stage-test-app.sh v1 target/release/hub-test-app.exe "$HOME/tracer/v1"
"$HOME/tracer/v1/hub-test-app.exe" --print-version   # prints 1.0.0
```

Copy the whole `~/tracer/v1` folder to the Linux PC (for example `scp -r`), outside every Git clone, as `~/tracer/v1`. Nothing in it is secret.

## C. Publish and upload from the Linux PC

1. **Usage file.** Run the GraphQL query in `tools/hub-publish/README.md` ("The account budget") through Executor, and save the whole JSON answer as `~/tracer/usage.json`. It's good for 6 hours. Or, if the account is known to be idle, a hand-written file with `measured_at` set to now:
   `{ "measured_at": <unix seconds>, "storage_bytes": <bytes>, "class_a_this_month": <n>, "class_b_this_month": <n>, "kv_reads_today": <n> }`
2. **R2 credentials** in the shell environment only (never a file in a clone): `HUB_R2_ENDPOINT=https://<account id>.r2.cloudflarestorage.com`, `HUB_R2_ACCESS_KEY_ID`, `HUB_R2_SECRET_ACCESS_KEY` (an R2 token scoped to Object Read & Write on `buildmed-hub-builds`). Or a `NAME=value` file outside every clone, mode 600, passed with `--credentials`.
3. **Publish and upload** from the hub clone, with the repo's `keys/` as the evidence (root 1 and the key authorisation, both public):

   ```sh
   cargo run -p hub-publish --release --locked -- \
     --build ~/tracer/v1 --out ~/tracer/publish --key <release key file> \
     --product hub-test-app --channel stable --os windows --arch x86_64 \
     --build-id 2026.12.19-0001 --version 1.0.0 --epoch 1 --sequence 1 \
     --entry hub-test-app.exe --min-hub-version 0.1.0 --expires-in-days 30 \
     --upload --usage ~/tracer/usage.json --evidence keys
   ```

   `<release key file>` is `product-release.key` in the private keys folder; it asks for the password. The output folder `~/tracer/publish` must be outside every clone and must be kept: part E restores from it, and the next publish of this track reuses it. If a run stops part-way, finish it with `hub-publish upload --out ~/tracer/publish --product hub-test-app --channel stable --os windows --arch x86_64 --usage ~/tracer/usage.json --evidence keys`.
4. **Check through the Worker**, with `auth() { printf 'Authorization: Bearer %s\n' "$(cat ~/andor.key.txt)"; }`:
   - `auth | curl -sS -H @- "$W/releases/hub-test-app/stable/windows-x86_64/release.json"` prints the record (`"version":"1.0.0"`, `"epoch":1`, `"sequence":1`).
   - `curl -sS -o /dev/null -w '%{http_code}\n' "$W/releases/hub-test-app/stable/windows-x86_64/release.json"` (no key) → `401`.

## D. Build the installer on Andor

In PowerShell at the repo root, with the address from part A:

```powershell
$env:BUILDMED_HUB_WORKER_URL = "https://dl.buildmed.org"
python -I scripts/build_installer.py
Remove-Item Env:\BUILDMED_HUB_WORKER_URL
```

The script runs `cargo tauri build` in `apps\hub` and fails if a build path is left in what ships; a plain `cargo tauri build` stops before bundling ([`docs/crash-reports.md`](crash-reports.md), "Readable stack traces"). Keep `target\release\buildmed_hub.pdb` with an installer that reports crashes.

That hub can download but not sign in. What players get is built as [`docs/releasing.md`](releasing.md) says.

The address is compiled in (`apps/hub/src-tauri/src/config.rs`): cargo rebuilds the hub when the variable changes, and a build made without it says "Product downloads aren't set up in this build of BuildMed Hub yet." Check it went in: `Select-String -Path "target\release\BuildMed Hub.exe" -Pattern "dl.buildmed.org" -SimpleMatch -Quiet` → `True`. The installer is `target\release\bundle\nsis\BuildMed Hub_<version>_x64-setup.exe`. The hub also embeds the real root (`keys/embedded.json`) and the updater key, whatever the variable says.

Then send the tester key to Andor privately (its contents only; the clipboard is enough) and delete `~/andor.key.txt` on the Linux PC after the run.

## E. Install the hub, then the tamper tests

1. **A clean start.** On Andor, if a hub was installed before, uninstall it from Settings → Apps, then delete `%ProgramFiles%\BuildMed\Library\hub-test-app` (admin), `%ProgramData%\BuildMed\Hub\state\index\*` (admin) and `%LOCALAPPDATA%\org.buildmed.hub\trust`. Restart Andor's session if a hub process is still listed.
2. **Install the hub.** Run the setup exe as a standard user. **Exactly one UAC prompt** appears; accept it. Accept the tester licence (`tester-3`), keep the default folder, finish with "Run BuildMed Hub" ticked. Check:
   - The hub opens. In Task Manager → Details (add the **Elevated** column with right-click → Select columns), `BuildMed Hub.exe` shows **No**.
   - `%ProgramFiles%\BuildMed\Library\` and `%ProgramData%\BuildMed\Hub\state\` exist.
3. **The tester key.** In the hub, Settings → Account, paste the key and save. Go back to the library.
4. **Tampered release record.** On the Linux PC, replace the record in R2 with one changed byte, keeping its signature:

   ```sh
   T=~/tracer/tamper; mkdir -p "$T"; R=releases/hub-test-app/stable/windows-x86_64
   sed 's/"1\.0\.0"/"1.0.1"/' ~/tracer/publish/$R/release.json > "$T/release.json"
   cmp -s ~/tracer/publish/$R/release.json "$T/release.json" && echo "nothing changed: check the record's spelling"
   ```

   Upload `$T/release.json` over `$R/release.json` (`PUT /accounts/<account>/r2/buckets/buildmed-hub-builds/objects/<key>` through Executor, or `npx wrangler r2 object put buildmed-hub-builds/$R/release.json --file "$T/release.json" --remote` with a token in the shell). Then on Andor, click **Install** on the Hub Test App tile.
   **Refusal looks like:** the tile shows "A download failed its security check, so nothing was installed. Try again; if it keeps happening, tell BuildMed." Its details name the signature (the record doesn't verify with the key that signed it). `%ProgramFiles%\BuildMed\Library\hub-test-app\` has no `builds\` folder and no `receipt.json`.
   **Restore** by putting `~/tracer/publish/$R/release.json` back the same way.
5. **Tampered chunk.** Pick the chunk of `data/greeting.txt` from the descriptor, and flip its last byte:

   ```sh
   D=$(ls ~/tracer/publish/descriptors/)    # the only descriptor
   C=$(jq -r '.files[] | select(.path == "data/greeting.txt") | .chunks[0].blake3' ~/tracer/publish/descriptors/$D)
   python3 -I -c 'import sys; b = bytearray(open(sys.argv[1], "rb").read()); b[-1] ^= 1; open(sys.argv[2], "wb").write(b)' \
     ~/tracer/publish/chunks/$C "$T/chunk"
   ```

   Upload `$T/chunk` over `chunks/$C` as in step 4, then click **Install** again on Andor.
   **Refusal looks like:** the same "failed its security check" message; its details name the chunk (`chunks/<digest>`) and say its hash (or, for a zstd chunk, its decoding) didn't match. The record verifies this time, but no build is activated: no `receipt.json`, no `builds\` folder.
   **Restore** `chunks/$C` from `~/tracer/publish/chunks/$C`.
6. **Check R2 is whole again:** run the `hub-publish upload …` command from part C step 3 (with a fresh usage file if 6 hours have passed). It reads every object back and compares it; it must finish with nothing to write and no mismatch. If it reports a mismatch, the restore went wrong: put that object back from `~/tracer/publish` and run it again.

## F. Install and launch through the Worker

1. In the hub, click **Install** on the Hub Test App tile. **No UAC prompt** appears. The progress bar runs, then the tile offers **Play**.
2. Click **Play**. The Hub Test App's box shows version `1.0.0`, its greeting and its data files. Close it.
3. Check the files, in PowerShell:

   ```powershell
   Get-Content "$env:ProgramFiles\BuildMed\Library\hub-test-app\receipt.json"
   Get-ChildItem "$env:ProgramFiles\BuildMed\Library\hub-test-app\builds" -Recurse | Select-Object FullName
   $exe = Get-ChildItem "$env:ProgramFiles\BuildMed\Library\hub-test-app\builds\*\hub-test-app.exe" | Select-Object -First 1
   & $exe.FullName --print-version | Out-String   # 1.0.0
   ```

4. **Screenshots** for the issue (no tester key, account ID or token on screen): the setup's UAC prompt and licence page, the hub with the Hub Test App installed, the test app's box, and the two refusals from part E. Put them on #19, not in the repo.
5. **Optional, launch-time check:** as an administrator, append a byte to `builds\<buildId>\data\greeting.txt`, then click **Play** as the standard user. The hub refuses: "The installed files failed their security check, so the product wasn't started. Install it again." Repair is #21; for now uninstall the product folder by hand.

## G. Afterwards

- Tick #19's acceptance criteria with the results, and close it.
- Delete the tester key copies (`~/andor.key.txt`, Andor's clipboard history). Keep the key itself in the hub on Andor for later tests, or revoke it (`worker/DEPLOY.md`, step 7).
- Keep `~/tracer/publish` on the Linux PC: the next Hub Test App release (v2, #20) publishes into the same folder at `--sequence 2`.
- Put the namespace ID into `worker/wrangler.toml` if `worker/DEPLOY.md` step 2's PR hasn't landed yet.
