# hub-publish

The publisher (#10): turns a build folder into the objects the hub downloads, in a local output folder. Uploading to R2, with the account budget, is #16. It is a developer tool and never ships; it needs no admin rights.

## What it writes

```text
<out>/chunks/<decoded BLAKE3>                                 one object per distinct chunk, never overwritten
<out>/descriptors/<BLAKE3 of the bytes>                       the build descriptor, never overwritten
<out>/releases/<product>/<channel>/<os>-<arch>/release.json   the current release record
<out>/releases/<product>/<channel>/<os>-<arch>/release.sig    its minisign signature
<out>/releases/<product>/<channel>/<os>-<arch>/history/       every record published, as <epoch>-<sequence>.json and .sig
```

- **Chunks:** each file is cut with FastCDC v2020 (256 KiB / 1 MiB / 4 MiB, normalisation level 1, the default gear table; ADR 0002). A file no longer than 256 KiB is one chunk, and an empty file has none. Each chunk is one zstd level 3 frame (window at most 4 MiB, content size declared, no dictionary), or raw when zstd saves less than 1/32 of it. The engine accepts a zstd chunk only if its encoded length is at most its decoded length (#50); the publisher's 1/32 rule keeps every new zstd chunk strictly smaller, and a small chunk that doesn't compress is stored raw. A chunk already stored is reused only if the engine's own staging check accepts it.
- **The descriptor and the record** are checked with the engine's own parsers before they are written, and the signature with the engine's verifier.
- **Publishing again** into the same folder reuses the chunks already there, so a new version stores only what changed. A record replaces the stored one only at a higher (epoch, sequence) than any in `history/`, checked before anything is stored. One publisher holds a track at a time (`.publish.lock`; delete it by hand only if a publish was interrupted).
- **The history is checked, not trusted.** Every history file and stored object must be a regular file, never a link, which is refused rather than followed. Each history record must parse, name its track and the position its file name gives, and carry one release signature by the key it names, verified when that is the key in use. Every name in `history/` must be exactly as the publisher writes it, so `1-9.JSON` can't hide a record, and a temporary file an interrupted publish left there stops the next one until it is checked and deleted. A track with a current pair must have a plain, non-empty `history/`. A half-replaced current pair is repaired only from a pair the publishing key verifies; one signed by another key is left for you to restore by hand.
- **Keys and build IDs:** across every track in the output folder, each epoch has one release key ID, and no key ID serves two epochs (ADR 0005). A build ID already published for the product and platform, on any channel, may be published again only with the same descriptor (ADR 0002).
- **Refused locations:** a key file inside the build or the output (or a copy or hard link of it in the build), an output folder overlapping the build or inside a Git working tree, and linked object folders. The output folder needs hard links, so not FAT or exFAT.
- **Reproducible:** the same build, options and key give the same bytes, signature included. Pass `--issued-at` to repeat a publish exactly.

## Running it

```sh
cargo build -p hub-test-app --release --locked
bash scripts/stage-test-app.sh v1 target/release/hub-test-app.exe <build folder>
cargo run -p hub-publish --release --locked -- \
  --build <build folder> --out <output folder> --key <release key file> \
  --product hub-test-app --channel stable --os windows --arch x86_64 \
  --build-id 2026.12.19-0001 --version 1.0.0 --epoch 1 --sequence 1 \
  --entry hub-test-app.exe
```

`--help` lists every option. The release key is a password-protected minisign Ed25519 secret key file, kept outside any Git working tree (ADR 0003); the tool refuses one inside a clone. It asks for the password on the terminal and never prints, logs or stores it. The real key is made by the key ceremony (`hub-keys`, `docs/keys.md`). Tests use throwaway keys made at run time.
