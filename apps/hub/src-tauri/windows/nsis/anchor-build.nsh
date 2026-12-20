; BuildMed: bundle this release's installer-only trust helper. Build it here
; so even a standalone bundle can't silently reuse an earlier release's root.
!if "${ARCH}" == "arm64"
  !define BM_ANCHOR_TARGET "aarch64-pc-windows-msvc"
!else
  !define BM_ANCHOR_TARGET "x86_64-pc-windows-msvc"
!endif
!define BM_WORKSPACE "${TAURIDIR}\..\..\.."
!system 'cargo build --locked --release --manifest-path "${BM_WORKSPACE}\apps\hub-anchor\Cargo.toml" --target-dir "${BM_WORKSPACE}\target" --target ${BM_ANCHOR_TARGET}' = 0
!define BM_ANCHOR_EXE "${BM_WORKSPACE}\target\${BM_ANCHOR_TARGET}\release\hub-anchor.exe"
