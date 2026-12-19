# Trust test vectors

Made with `rsign2` 0.7.0, an independent minisign implementation, so the engine's
verifier is checked against a signer it doesn't share code with:

```
rsign generate -E -W -p rsign-ed25519.pub -s <outside the repo>
rsign sign -W -s <key> -p rsign-ed25519.pub -x release-record.json.minisig \
  -t "buildmed-hub/release/1" ../release-record.json
```

`-E` selects Ed25519: rsign2 0.7 and minisign 0.12 default to SLH-DSA (ADR 0003,
"Minisign format"). The secret key was thrown away; only the public key and the
signature are kept.

- `rsign-ed25519.pub`: the public key, key ID `A388B17ED3084428`.
- `release-record.json.minisig`: a pre-hashed (`ED`) signature over the exact bytes
  of `../release-record.json`, with the release purpose as its trusted comment.
