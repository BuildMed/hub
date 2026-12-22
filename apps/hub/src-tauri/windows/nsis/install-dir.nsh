; BuildMed Hub: checks on the folder setup installs into (ADR 0004).
;
; First-party. Included by `setup-pages.nsh`, and by `tests/install-dir.nsi`,
; which runs the checks without elevation. Needs LogicLib, FileFunc,
; ${PRODUCTNAME} and ${MAINBINARYNAME}.

!include "${__FILEDIR__}\stage-name.nsh"
!ifndef BUILDMED_EXACT_DEFINED
!define BUILDMED_EXACT_DEFINED
; Stack in: two strings. Stack out: 1 when their UTF-16 code units match
; exactly (ordinal, case-sensitive), else 0. NSIS's == and S== are both
; linguistic (lstrcmpiW / lstrcmpW): they equate e.g. U+2024 with ".",
; U+205F with " ", and "<soft hyphen>." with ".". CompareStringOrdinal with
; bIgnoreCase=0 compares raw UTF-16 code units and returns CSTR_EQUAL (2).
Function BuildMedExact
  Exch $0 ; second string
  Exch
  Exch $1 ; first string
  Push $2
  System::Call 'kernel32::CompareStringOrdinal(w r1, i -1, w r0, i -1, i 0) i .r2'
  ${If} $2 = 2
    StrCpy $0 1
  ${Else}
    StrCpy $0 0
  ${EndIf}
  Pop $2
  Pop $1
  Exch $0
FunctionEnd
!endif

; $R0: a folder. Resolves "." and ".." in a full path, drops trailing
; backslashes (keeping a drive root's "D:\"), then adds a "BuildMed Hub"
; folder unless $R0 already ends in one, so setup always installs into a
; folder of its own, like the standard directory page.
Function BuildMedProductFolder
  Push $R2
  Push $R3
  Push $R4
  StrCpy $R2 "$R0" 2 1
  Push $R2
  Push ":\"
  Call BuildMedExact
  Pop $R4
  ${If} $R4 = 1
    System::Call 'kernel32::GetFullPathNameW(w R0, i ${NSIS_MAX_STRLEN}, w .R2, p 0) i .R3'
    ${If} $R3 > 0
    ${AndIf} $R3 < ${NSIS_MAX_STRLEN}
      StrCpy $R0 "$R2"
    ${EndIf}
  ${EndIf}
  ${Do}
    StrLen $R3 "$R0"
    ${IfThen} $R3 <= 3 ${|} ${ExitDo} ${|}
    StrCpy $R2 "$R0" "" -1
    Push $R2
    Push "\"
    Call BuildMedExact
    Pop $R4
    ${IfThen} $R4 <> 1 ${|} ${ExitDo} ${|}
    StrCpy $R0 "$R0" -1
  ${Loop}
  ; Last component after the last exact "\" (0x5C), avoiding NSIS's
  ; linguistic ${GetFileName}.
  StrLen $R3 "$R0"
  IntOp $R4 $R3 - 1
  ${DoWhile} $R4 >= 0
    StrCpy $R2 "$R0" 1 $R4
    Push $R2
    Push "\"
    Call BuildMedExact
    Pop $R3
    ${IfThen} $R3 = 1 ${|} ${ExitDo} ${|}
    IntOp $R4 $R4 - 1
  ${Loop}
  IntOp $R4 $R4 + 1
  StrCpy $R2 "$R0" "" $R4
  Push $R2
  Push "${PRODUCTNAME}"
  Call BuildMedSamePath
  Pop $R4
  ${If} $R4 <> 1
    StrCpy $R2 "$R0" "" -1
    Push $R2
    Push "\"
    Call BuildMedExact
    Pop $R4
    ${If} $R4 = 1
      StrCpy $R0 "$R0${PRODUCTNAME}"
    ${Else}
      StrCpy $R0 "$R0\${PRODUCTNAME}"
    ${EndIf}
  ${EndIf}
  Pop $R4
  Pop $R3
  Pop $R2
FunctionEnd

; Stack in: one path component. Stack out: 1 when Windows reserves it (a
; device name such as CON, COM1, COM¹ or CONIN$$, with or without an extension,
; or a name ending in an ordinary dot or space), else 0. All comparisons are
; ordinal (UTF-16 code units, not NSIS's linguistic == / S==).
Function BuildMedIsReservedName
  Exch $0
  Push $1
  Push $2
  Push $3
  Push $4
  StrLen $3 "$0"
  ${If} $3 = 0
    StrCpy $0 0
    Goto reserved_done
  ${EndIf}
  StrCpy $1 "$0" "" -1
  Push $1
  Push "."
  Call BuildMedExact
  Pop $2
  Push $1
  Push " "
  Call BuildMedExact
  Pop $4
  ${If} $2 = 1
  ${OrIf} $4 = 1
    StrCpy $0 1
    Goto reserved_done
  ${EndIf}
  ; The part before the first exact "." (U+002E).
  System::Call '*(&w${NSIS_MAX_STRLEN} r0) p .r4'
  StrCpy $2 0
  ${DoWhile} $2 < $3
    IntOp $1 $2 * 2
    IntOp $1 $4 + $1
    System::Call '*$1(&i2 .r1)'
    IntOp $1 $1 & 0xFFFF
    ${IfThen} $1 = 0x2E ${|} ${ExitDo} ${|}
    IntOp $2 $2 + 1
  ${Loop}
  System::Free $4
  StrCpy $1 "$0" $2
  StrCpy $0 0
  ; Ordinal case-insensitive match against the reserved device names. Guard
  ; against "|" inside $1 so it can never span two entries.
  System::Call 'kernel32::FindStringOrdinal(i 0, w r1, i -1, w "|", i -1, i 0) i .r2'
  ${If} $2 < 0
    StrCpy $4 "|$1|"
    System::Call 'kernel32::FindStringOrdinal(i 0, w "|CON|PRN|AUX|NUL|COM1|COM2|COM3|COM4|COM5|COM6|COM7|COM8|COM9|LPT1|LPT2|LPT3|LPT4|LPT5|LPT6|LPT7|LPT8|LPT9|CONIN$$|CONOUT$$|COM¹|COM²|COM³|LPT¹|LPT²|LPT³|", i -1, w r4, i -1, i 1) i .r2'
    ${If} $2 >= 0
      StrCpy $0 1
    ${EndIf}
  ${EndIf}
  reserved_done:
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; $R0: a folder exactly as the player typed it or passed it, before "." and
; ".." are resolved (resolving drops trailing dots and spaces, so "Foo." and
; "Foo" would look the same). $R1: empty when every name in it is allowed,
; or else the reason. Rejects the characters Windows forbids in names, and
; any component Windows reserves (CON, COM1, "name.", "name "), apart from
; the exact "." and ".." components themselves. Every character and component
; test inspects raw UTF-16 code units (never NSIS's linguistic == or S==).
Function BuildMedCheckNames
  Push $0
  Push $1
  Push $2
  Push $R2
  Push $R3
  Push $R4
  Push $R5
  StrCpy $R1 ""

  ; Read the UTF-16 code units once for every scan below.
  StrLen $R4 "$R0"
  System::Call '*(&w${NSIS_MAX_STRLEN} R0) p .R3'

  ; 1. No control characters (code units below 0x20, such as a tab).
  StrCpy $R5 0
  ${DoWhile} $R5 < $R4
    IntOp $R2 $R5 * 2
    IntOp $R2 $R3 + $R2
    System::Call '*$R2(&i2 .R2)'
    IntOp $R2 $R2 & 0xFFFF
    ${If} $R2 < 0x20
      StrCpy $R1 "Folder names can't contain control characters such as tabs. Choose another folder."
      Goto names_done
    ${EndIf}
    IntOp $R5 $R5 + 1
  ${Loop}

  ; 2. No characters Windows forbids in names (< > " | ? * : /). The drive's
  ; ":" is index 1, so the scan starts at 2.
  StrCpy $R5 2
  ${DoWhile} $R5 < $R4
    IntOp $R2 $R5 * 2
    IntOp $R2 $R3 + $R2
    System::Call '*$R2(&i2 .R2)'
    IntOp $R2 $R2 & 0xFFFF
    ${If} $R2 = 0x3C ; <
    ${OrIf} $R2 = 0x3E ; >
    ${OrIf} $R2 = 0x22 ; "
    ${OrIf} $R2 = 0x7C ; |
    ${OrIf} $R2 = 0x3F ; ?
    ${OrIf} $R2 = 0x2A ; *
    ${OrIf} $R2 = 0x3A ; :
    ${OrIf} $R2 = 0x2F ; /
      StrCpy $R1 "Folder names can't contain < > $\" | ? * : or /. Use \ between folders, and choose another folder."
      Goto names_done
    ${EndIf}
    IntOp $R5 $R5 + 1
  ${Loop}

  ; 3. Components end at an exact backslash (0x5C) or at the end of the text.
  ; "." and ".." are skipped only on exact code units (so "<soft hyphen>."
  ; and "<U+2024>." still reach BuildMedIsReservedName and are refused).
  StrCpy $0 3 ; start of current component
  StrCpy $R5 3
  ${DoWhile} $R5 <= $R4
    StrCpy $R2 0
    ${If} $R5 < $R4
      IntOp $R2 $R5 * 2
      IntOp $R2 $R3 + $R2
      System::Call '*$R2(&i2 .R2)'
      IntOp $R2 $R2 & 0xFFFF
    ${EndIf}
    ${If} $R5 = $R4
    ${OrIf} $R2 = 0x5C ; backslash
      IntOp $1 $R5 - $0 ; component length
      ${If} $1 > 0
        StrCpy $2 0 ; 1 when exact "." or ".."
        ${If} $1 = 1
          IntOp $R2 $0 * 2
          IntOp $R2 $R3 + $R2
          System::Call '*$R2(&i2 .R2)'
          IntOp $R2 $R2 & 0xFFFF
          ${IfThen} $R2 = 0x2E ${|} StrCpy $2 1 ${|}
        ${ElseIf} $1 = 2
          IntOp $R2 $0 * 2
          IntOp $R2 $R3 + $R2
          System::Call '*$R2(&i2 .R2)'
          IntOp $R2 $R2 & 0xFFFF
          ${If} $R2 = 0x2E
            IntOp $R2 $0 + 1
            IntOp $R2 $R2 * 2
            IntOp $R2 $R3 + $R2
            System::Call '*$R2(&i2 .R2)'
            IntOp $R2 $R2 & 0xFFFF
            ${IfThen} $R2 = 0x2E ${|} StrCpy $2 1 ${|}
          ${EndIf}
        ${EndIf}
        ${If} $2 = 0
          StrCpy $1 "$R0" $1 $0
          Push $1
          Call BuildMedIsReservedName
          Pop $R2
          ${If} $R2 = 1
            StrCpy $R1 "$\"$1$\" is a name Windows reserves. Choose another folder."
            Goto names_done
          ${EndIf}
        ${EndIf}
      ${EndIf}
      IntOp $0 $R5 + 1
    ${EndIf}
    IntOp $R5 $R5 + 1
  ${Loop}

  names_done:
  System::Free $R3
  Pop $R5
  Pop $R4
  Pop $R3
  Pop $R2
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; Files setup overwrites on upgrade must be regular files or missing.
!macro BuildMedCheckOptionalFile name
  System::Call 'kernel32::GetFileAttributesW(w "$R0\${name}") i .R3 ?e'
  Pop $R2 ; GetLastError
  ${If} $R3 = -1
    ${If} $R2 <> 2
      StrCpy $R1 "Setup can't check $R0\${name} (error $R2). Choose another folder."
    ${EndIf}
  ${Else}
    IntOp $R3 $R3 & 0x410
    ${If} $R3 <> 0
      StrCpy $R1 "$R0\${name} isn't a regular file. Choose another folder."
    ${EndIf}
  ${EndIf}
!macroend

; $R0: the folder to install in. On return $R0 is its canonical form, and $R1
; is empty when the folder is acceptable, or else the reason it isn't.
;
; The folder must:
; - be a full path ("X:\...") with no characters Windows forbids in names,
;   and still be one after "." and ".." are resolved (device names such as
;   CON turn into "\\.\CON" and fail);
; - not be a drive root, and be on a local fixed drive;
; - not be inside the Windows folder;
; - not be %ProgramFiles%\BuildMed (the default Library's tree), or inside or
;   above it;
; - for now, sit directly inside Program Files or Program Files (x86): see below;
; - have no file and no reparse point (junction, symlink, mount point) in
;   any existing part of its path;
; - be missing, empty, or an existing BuildMed Hub install (holding the
;   hub's exe as a regular file), so that setup never overwrites, and
;   uninstall never deletes, another app's files.
;
; Directly inside Program Files, because the hub is installed for every user
; and its files run elevated (the uninstaller) and as other users. A folder
; that standard users can write to would let one of them plant code. Program
; Files itself is admin-only, but folders other apps create inside it may not
; be (a game launcher's folder often grants Users full control), so only a
; new "BuildMed Hub" folder directly under it is safe without an ACL check.
; #34 built the machine-wide folders but kept this limit; lifting it needs
; the parent ACL checks in ADR 0004's "Custom install folder" (decisions.md).
; The reparse-point check here is by name, for the message on the page;
; `Section Install` checks the folder again by handle, one component at a
; time from the volume root (BuildMedCheckInstallDirByHandle in
; machine-folders.nsh), before it copies anything.
Function BuildMedCheckInstallDir
  Push $R2
  Push $R3
  Push $R4
  Push $R5
  StrCpy $R1 ""

  ; A full local path, "X:\...", where X is an ASCII drive letter, followed
  ; by exact ":" (0x3A) and "\" (0x5C). Checking raw UTF-16 code units avoids
  ; linguistic look-alikes and rejects UNC paths, relative paths and "1:\x".
  StrLen $R4 "$R0"
  ${If} $R4 < 3
    StrCpy $R1 "Enter a full folder path on a local drive, such as $PROGRAMFILES64\${PRODUCTNAME}."
    Goto done
  ${EndIf}
  System::Call '*(&w4 R0) p .R3'
  System::Call '*$R3(&i2 .R2, &i2 .R4, &i2 .R5)'
  System::Free $R3
  IntOp $R2 $R2 & 0xFFFF
  IntOp $R4 $R4 & 0xFFFF
  IntOp $R5 $R5 & 0xFFFF
  StrCpy $R3 0
  ${If} $R2 >= 0x41
  ${AndIf} $R2 <= 0x5A
    StrCpy $R3 1
  ${ElseIf} $R2 >= 0x61
  ${AndIf} $R2 <= 0x7A
    StrCpy $R3 1
  ${EndIf}
  ${If} $R3 <> 1
  ${OrIf} $R4 <> 0x3A
  ${OrIf} $R5 <> 0x5C
    StrCpy $R1 "Enter a full folder path on a local drive, such as $PROGRAMFILES64\${PRODUCTNAME}."
    Goto done
  ${EndIf}

  Call BuildMedCheckNames
  ${If} $R1 != ""
    Goto done
  ${EndIf}

  ; Resolve "." and ".." so that they can't hide where the files really go.
  System::Call 'kernel32::GetFullPathNameW(w R0, i ${NSIS_MAX_STRLEN}, w .R2, p 0) i .R3'
  ${If} $R3 = 0
  ${OrIf} $R3 >= ${NSIS_MAX_STRLEN}
    StrCpy $R1 "That folder path isn't valid. Choose another folder."
    Goto done
  ${EndIf}
  StrCpy $R0 "$R2"
  StrCpy $R3 "$R0" 2 1
  Push $R3
  Push ":\"
  Call BuildMedExact
  Pop $R4
  ${If} $R4 <> 1
    StrCpy $R1 "That folder path isn't valid. Choose another folder."
    Goto done
  ${EndIf}
  ${Do}
    StrLen $R3 "$R0"
    ${IfThen} $R3 <= 3 ${|} ${ExitDo} ${|}
    StrCpy $R2 "$R0" "" -1
    Push $R2
    Push "\"
    Call BuildMedExact
    Pop $R4
    ${IfThen} $R4 <> 1 ${|} ${ExitDo} ${|}
    StrCpy $R0 "$R0" -1
  ${Loop}

  StrLen $R3 "$R0"
  ${If} $R3 <= 3
    StrCpy $R1 "Choose a folder, not the root of a drive."
    Goto done
  ${EndIf}
  ; Room for the hub's files under MAX_PATH (260), which NSIS works within.
  ${If} $R3 > 200
    StrCpy $R1 "That folder path is too long. Choose a shorter one."
    Goto done
  ${EndIf}

  ; DRIVE_FIXED is 3.
  StrCpy $R2 "$R0" 3
  System::Call 'kernel32::GetDriveTypeW(w R2) i .R3'
  ${If} $R3 <> 3
    StrCpy $R1 "Choose a folder on a local drive."
    Goto done
  ${EndIf}

  ; Not inside the Windows folder (compared as Windows compares names).
  StrLen $R3 "$WINDIR"
  StrCpy $R2 "$R0" $R3
  Push $R2
  Push "$WINDIR"
  Call BuildMedSamePath
  Pop $R4
  ${If} $R4 = 1
    StrLen $R5 "$R0"
    ${If} $R5 = $R3
      StrCpy $R1 "${PRODUCTNAME} can't be installed in $WINDIR. Choose another folder."
      Goto done
    ${EndIf}
    StrCpy $R2 "$R0" 1 $R3
    Push $R2
    Push "\"
    Call BuildMedExact
    Pop $R4
    ${If} $R4 = 1
      StrCpy $R1 "${PRODUCTNAME} can't be installed in $WINDIR. Choose another folder."
      Goto done
    ${EndIf}
  ${EndIf}

  ; Not the default Library's folder tree, and not holding it: setup gives
  ; %ProgramFiles%\BuildMed\ its own ACLs and lets users write to Library\
  ; (ADR 0004). Custom Libraries are known only from the Hub index, which
  ; doesn't exist yet; while the hub installs only directly inside Program
  ; Files, which users can't write to, no custom Library can overlap it.
  Push "$R0"
  Push "$PROGRAMFILES64\BuildMed"
  Call BuildMedOverlaps
  Pop $R4
  ${If} $R4 = 1
    StrCpy $R1 "$PROGRAMFILES64\BuildMed holds the BuildMed Library. Install ${PRODUCTNAME} in a folder of its own, such as $PROGRAMFILES64\${PRODUCTNAME}."
    Goto done
  ${EndIf}

  ; Directly inside Program Files, until #34 (see above). The tests compile
  ; with BUILDMED_TEST_ANY_FOLDER to reach the checks below with fixtures in
  ; %TEMP%; the installer never defines it.
  !ifndef BUILDMED_TEST_ANY_FOLDER
  ; The parent by Windows' own string rule (PathRemoveFileSpecW splits on
  ; the backslash code unit). NSIS's ${GetParent} compares linguistically,
  ; so it would take "C:\Program Files<soft hyphen>Example", a sibling
  ; folder any user can create, for a child of "C:\Program Files".
  StrCpy $R2 "$R0"
  System::Call 'shlwapi::PathRemoveFileSpecW(w R2R2)' ; in and out through $R2
  Push $R2
  Push "$PROGRAMFILES64"
  Call BuildMedSamePath
  Pop $R4
  Push $R2
  Push "$PROGRAMFILES32"
  Call BuildMedSamePath
  Pop $R5
  ${If} $R4 <> 1
  ${AndIf} $R5 <> 1
    StrCpy $R1 "For now ${PRODUCTNAME} installs only in a folder of its own directly inside $PROGRAMFILES64 or $PROGRAMFILES32, which only administrators can change."
    Goto done
  ${EndIf}
  !endif

  ; Every existing part of the path, below the drive root, must be a real
  ; folder: not a file, and not a reparse point. FILE_ATTRIBUTE_DIRECTORY is
  ; 0x10, FILE_ATTRIBUTE_REPARSE_POINT is 0x400, INVALID_FILE_ATTRIBUTES is -1.
  StrLen $R4 "$R0"
  StrCpy $R5 3
  ${Do}
    IntOp $R5 $R5 + 1
    ${If} $R5 > $R4
      ${ExitDo}
    ${EndIf}
    ${If} $R5 < $R4
      StrCpy $R2 "$R0" 1 $R5
      Push $R2
      Push "\"
      Call BuildMedExact
      Pop $R3
      ${IfThen} $R3 <> 1 ${|} ${Continue} ${|}
    ${EndIf}
    StrCpy $R2 "$R0" $R5
    System::Call 'kernel32::GetFileAttributesW(w R2) i .R3 ?e'
    Pop $R1 ; GetLastError
    ${If} $R3 = -1
      ; ERROR_FILE_NOT_FOUND (2) or ERROR_PATH_NOT_FOUND (3): this part and
      ; everything below it don't exist yet. Anything else (access denied,
      ; a bad name) means setup can't tell, so it refuses.
      ${If} $R1 = 2
      ${OrIf} $R1 = 3
        StrCpy $R1 ""
        ${ExitDo}
      ${EndIf}
      StrCpy $R1 "Setup can't check $R2 (error $R1). Choose another folder."
      Goto done
    ${EndIf}
    IntOp $R1 $R3 & 0x400
    ${If} $R1 <> 0
      StrCpy $R1 "$R2 is a link or junction, which setup can't install through. Choose another folder."
      Goto done
    ${EndIf}
    IntOp $R1 $R3 & 0x10
    ${If} $R1 = 0
      StrCpy $R1 "$R2 is a file, not a folder. Choose another folder."
      Goto done
    ${EndIf}
    StrCpy $R1 ""
  ${Loop}

  ; An existing folder must be empty or hold BuildMed Hub already.
  System::Call 'kernel32::GetFileAttributesW(w R0) i .R3'
  ${If} $R3 <> -1
    System::Call 'kernel32::GetFileAttributesW(w "$R0\${MAINBINARYNAME}.exe") i .R3'
    ${If} $R3 <> -1
      IntOp $R3 $R3 & 0x410
      ${If} $R3 = 0
        !insertmacro BuildMedCheckOptionalFile "uninstall.exe"
        ${IfThen} $R1 != "" ${|} Goto done ${|}
        !insertmacro BuildMedCheckOptionalFile "THIRD-PARTY-NOTICES.txt"
        Goto done
      ${EndIf}
    ${EndIf}
    ClearErrors
    FindFirst $R2 $R3 "$R0\*.*"
    ${If} ${Errors}
    ${OrIf} $R2 == ""
      StrCpy $R1 "Setup can't read $R0. Choose another folder."
      Goto done
    ${EndIf}
    ${Do}
      ; Stop only when FindNext ends the listing (StrLen, not $R3 != "",
      ; because NSIS's != treats a file named "<soft hyphen>" as empty).
      StrLen $R4 "$R3"
      ${IfThen} $R4 = 0 ${|} ${ExitDo} ${|}
      ; "." and ".." by ordinal code-unit equality: NSIS's S== is linguistic
      ; and equates "<U+2024>" with ".".
      Push $R3
      Push "."
      Call BuildMedExact
      Pop $R4
      Push $R3
      Push ".."
      Call BuildMedExact
      Pop $R5
      ${If} $R4 <> 1
      ${AndIf} $R5 <> 1
        ; A crashed setup may have staged the helper before copying
        ; the hub. Only the later handle check can verify and remove it.
        !insertmacro BuildMedStageName "" $R3 $R4 $R5
        ${If} $R5 <> 1
          StrCpy $R1 "$R0 already has other files in it. Choose an empty folder or a new one."
          ${ExitDo}
        ${EndIf}
      ${EndIf}
      ClearErrors
      FindNext $R2 $R3
      ${IfThen} ${Errors} ${|} StrCpy $R3 "" ${|}
    ${Loop}
    FindClose $R2
  ${EndIf}

  done:
  Pop $R5
  Pop $R4
  Pop $R3
  Pop $R2
FunctionEnd



; $R0: a full path. On return, its canonical form ("." and ".." resolved,
; no trailing backslash except a drive root's), or unchanged if Windows
; can't resolve it. Used to compare two folders.
Function BuildMedCanonicalPath
  Push $R2
  Push $R3
  Push $R4
  System::Call 'kernel32::GetFullPathNameW(w R0, i ${NSIS_MAX_STRLEN}, w .R2, p 0) i .R3'
  ${If} $R3 > 0
  ${AndIf} $R3 < ${NSIS_MAX_STRLEN}
    StrCpy $R0 "$R2"
  ${EndIf}
  ${Do}
    StrLen $R3 "$R0"
    ${IfThen} $R3 <= 3 ${|} ${ExitDo} ${|}
    StrCpy $R2 "$R0" "" -1
    Push $R2
    Push "\"
    Call BuildMedExact
    Pop $R4
    ${IfThen} $R4 <> 1 ${|} ${ExitDo} ${|}
    StrCpy $R0 "$R0" -1
  ${Loop}
  Pop $R4
  Pop $R3
  Pop $R2
FunctionEnd

; Stack in: two paths. Stack out: 1 when they name the same folder as
; Windows compares names (ordinal, ignoring case), else 0. NSIS's own string
; comparisons are linguistic: they treat a soft hyphen as nothing and a
; composed "é" as its decomposed form, so "Program<soft hyphen> Files", a
; different folder any user may create at the drive root, would equal
; "Program Files". CompareStringOrdinal returns CSTR_EQUAL (2) on a match.
Function BuildMedSamePath
  Exch $0 ; second path
  Exch
  Exch $1 ; first path
  Push $2
  System::Call 'kernel32::CompareStringOrdinal(w r1, i -1, w r0, i -1, i 1) i .r2'
  ${If} $2 = 2
    StrCpy $0 1
  ${Else}
    StrCpy $0 0
  ${EndIf}
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Stack in: two full paths, each without a trailing backslash. Stack out: 1
; when they are the same folder or one is inside the other, as Windows
; compares names (ordinal, ignoring case), else 0.
Function BuildMedOverlaps
  Exch $0 ; second path
  Exch
  Exch $1 ; first path
  Push $2
  Push $3
  Push $4
  Push $5
  StrLen $2 $1
  StrLen $3 $0
  ${If} $2 < $3
    ; Swap, so that $1 is the longer one.
    StrCpy $4 $1
    StrCpy $1 $0
    StrCpy $0 $4
    StrCpy $4 $2
    StrCpy $2 $3
    StrCpy $3 $4
  ${EndIf}
  StrCpy $4 $1 $3
  Push $4
  Push $0
  Call BuildMedSamePath
  Pop $5
  StrCpy $4 $1 1 $3
  ; Lengths, not $4 == "": NSIS's == takes a soft hyphen for nothing.
  ${If} $5 = 1
  ${AndIf} $2 = $3
    StrCpy $0 1
  ${ElseIf} $5 = 1
    Push $4
    Push "\"
    Call BuildMedExact
    Pop $0
  ${Else}
    StrCpy $0 0
  ${EndIf}
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Stack out: this process's whole command line as Windows has it, read with
; GetCommandLineW. NSIS removes "/D=..." from $CMDLINE before .onInit, so
; the raw /D= value can only be read from here. Sets the error flag, and
; pushes "", when the line is longer than NSIS strings hold (it would be
; cut short, and could lose or shorten /D=).
Function BuildMedRawCommandLine
  Push $0
  Push $1
  Push $2
  System::Call 'kernel32::GetCommandLineW() p .r1'
  System::Call 'kernel32::lstrlenW(p r1) i .r2'
  ${If} $2 >= ${NSIS_MAX_STRLEN}
    StrCpy $0 ""
    SetErrors
  ${Else}
    System::Call 'kernel32::lstrcpynW(w .r0, p r1, i ${NSIS_MAX_STRLEN})'
  ${EndIf}
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; $R0 in: the real command line (BuildMedRawCommandLine). Out: $R0 is the
; folder given with /D=, exactly as typed ("" when empty or absent), and $R1
; is 1 if the line has a /D= option at all, else 0. NSIS strips the
; characters it can't use (and trailing spaces) from /D= before setting
; $INSTDIR, and ignores a relative or empty one, so setup checks this raw
; value instead.
;
; It walks the arguments the way NSIS's own parser does, by raw UTF-16 code
; units (never NSIS's linguistic == or S==): skip ordinary spaces (0x20); an
; argument that starts with an ordinary double quote (0x22) runs to the next
; double quote (no escapes) and is never an option; any other argument runs
; to the next ordinary space, and is /D= only if it immediately follows an
; ordinary space (so `"foo"/D=C:\x` and `"setup.exe"/D=C:\x` don't match) and
; starts with the exact code units `/`, `D`, `=` (case matters: `/d=` is not
; the option). The first /D= wins, and its value runs to the end of the line,
; because /D= must be last and can't be quoted (NSIS docs). Trailing ordinary
; spaces (0x20) are dropped.
Function BuildMedRawCmdLineDir
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  StrLen $1 "$R0"
  System::Call '*(&w${NSIS_MAX_STRLEN} R0) p .r0'
  StrCpy $2 0 ; position
  StrCpy $4 0 ; 1 immediately after an ordinary space (0x20)
  StrCpy $R1 0
  ${DoWhile} $2 < $1
    IntOp $5 $2 * 2
    IntOp $5 $0 + $5
    System::Call '*$5(&i2 .r3)'
    IntOp $3 $3 & 0xFFFF
    ${If} $3 = 0x20 ; ordinary space
      StrCpy $4 1
      IntOp $2 $2 + 1
      ${Continue}
    ${EndIf}
    ${If} $3 = 0x22 ; ordinary double quote
      StrCpy $4 0
      IntOp $2 $2 + 1
      ${DoWhile} $2 < $1
        IntOp $5 $2 * 2
        IntOp $5 $0 + $5
        System::Call '*$5(&i2 .r3)'
        IntOp $3 $3 & 0xFFFF
        IntOp $2 $2 + 1
        ${IfThen} $3 = 0x22 ${|} ${ExitDo} ${|}
      ${Loop}
      ${Continue}
    ${EndIf}
    ; An unquoted argument: /D= only directly after an ordinary space.
    ${If} $4 = 1
      IntOp $5 $2 + 3
      ${If} $5 <= $1
      ${AndIf} $3 = 0x2F ; '/'
        IntOp $5 $2 + 1
        IntOp $5 $5 * 2
        IntOp $5 $0 + $5
        System::Call '*$5(&i2 .r3, &i2 .r5)'
        IntOp $3 $3 & 0xFFFF
        IntOp $5 $5 & 0xFFFF
        ${If} $3 = 0x44 ; 'D'
        ${AndIf} $5 = 0x3D ; '='
          IntOp $2 $2 + 3
          StrCpy $R0 "$R0" "" $2
          StrCpy $R1 1
          ${ExitDo}
        ${EndIf}
      ${EndIf}
    ${EndIf}
    StrCpy $4 0
    ; To the next ordinary space.
    ${DoWhile} $2 < $1
      IntOp $5 $2 * 2
      IntOp $5 $0 + $5
      System::Call '*$5(&i2 .r3)'
      IntOp $3 $3 & 0xFFFF
      ${IfThen} $3 = 0x20 ${|} ${ExitDo} ${|}
      IntOp $2 $2 + 1
    ${Loop}
  ${Loop}
  System::Free $0
  ${If} $R1 = 1
    ; Drop trailing ordinary spaces (the shell may leave one).
    ${Do}
      StrLen $1 "$R0"
      ${IfThen} $1 = 0 ${|} ${ExitDo} ${|}
      StrCpy $3 "$R0" "" -1
      Push $3
      Push " "
      Call BuildMedExact
      Pop $4
      ${IfThen} $4 <> 1 ${|} ${ExitDo} ${|}
      StrCpy $R0 "$R0" -1
    ${Loop}
  ${Else}
    StrCpy $R0 ""
  ${EndIf}
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
