; Tests for machine-folders.nsh. Runs without elevation on folders in %TEMP%;
; `run_tests.py` builds and runs it and reads `machine-folders-results.txt`,
; written next to the exe.
;
; Unelevated, a folder can't be given to Administrators, so the tests stand
; the current user in for Administrators ($BuildMedAdmin and
; $BuildMedTestSid). Built with -DELEVATED (`run_tests.py --elevated`), it
; runs setup's own path instead: owner Administrators, the backup and restore
; privileges, and a folder owned by another account. What only a second
; account can show is listed in the README's "Testing".

Unicode true
!ifdef ELEVATED
  RequestExecutionLevel admin
!else
  RequestExecutionLevel user
!endif
SilentInstall silent
!ifndef OUTFILE
  !define OUTFILE "machine-folders-tests.exe"
!endif
OutFile "${OUTFILE}"

!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "Win\RestartManager.nsh"

!define BUILDMED_MACHINE_FOLDERS_TEST
!include "..\machine-folders.nsh"

Var Results
Var Failures
Var Fixtures
Var Me
Var PF
Var PD

; $R0: a path. Out: $R2, its owner and DACL as SDDL (AI and AR dropped), read
; by name; this is the test's own check, not setup's.
Function TestSddl
  Push $0
  Push $1
  Push $2
  Push $3
  StrCpy $2 0
  StrCpy $3 0
  System::Call 'advapi32::GetNamedSecurityInfoW(w R0, i 1, i 5, p 0, p 0, p 0, p 0, *p .r2)i.r0'
  StrCpy $R2 "<unreadable $0>"
  ${If} $0 = 0
    System::Call 'advapi32::ConvertSecurityDescriptorToStringSecurityDescriptorW(p r2, i 1, i 5, *p .r3, p 0)i.r0'
    ${If} $0 <> 0
      System::Call 'kernel32::lstrcpynW(w .R2, p r3, i ${NSIS_MAX_STRLEN})'
      System::Call 'kernel32::LocalFree(p r3)'
      Call BuildMedSddlNormalize
    ${EndIf}
    System::Call 'kernel32::LocalFree(p r2)'
  ${EndIf}
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; Stack in: a path, then SDDL on top. Sets that security descriptor on the
; path by name (a fixture, not setup's code). Out: 1 on success.
Function TestSetSddl
  Exch $0 ; SDDL
  Exch
  Exch $1 ; path
  Push $2
  Push $3
  StrCpy $2 0
  System::Call 'advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(w r0, i 1, *p .r2, p 0)i.r3'
  ${If} $3 <> 0
    ; DACL_SECURITY_INFORMATION, plus PROTECTED_DACL when the SDDL says "D:P".
    StrCpy $3 4
    ${If} $0 != ""
      Push $R0
      Push $R1
      StrCpy $R0 $0
      Push $1
      Push $2
      StrCpy $R1 0
      StrLen $1 $R0
      StrCpy $2 0
      ${DoWhile} $2 < $1
        StrCpy $R1 $R0 3 $2
        ${If} $R1 S== "D:P"
          StrCpy $3 0x80000004
          ${ExitDo}
        ${EndIf}
        IntOp $2 $2 + 1
      ${Loop}
      Pop $2
      Pop $1
      Pop $R1
      Pop $R0
    ${EndIf}
    System::Call 'advapi32::SetFileSecurityW(w r1, i r3, p r2)i.r0'
    System::Call 'kernel32::LocalFree(p r2)'
    ${If} $0 <> 0
      StrCpy $0 1
    ${EndIf}
  ${Else}
    StrCpy $0 0
  ${EndIf}
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

!macro SetSddl path sddl
  Push "${path}"
  Push "${sddl}"
  Call TestSetSddl
  Pop $R2
  ${If} $R2 <> 1
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  fixture: can't set ${sddl} on ${path}$\r$\n"
  ${EndIf}
!macroend

; Runs setup's folder code on the fixtures.
!macro RunSetup clean
  StrCpy $BMInstIdValid 0
  StrCpy $BuildMedPF $PF
  StrCpy $BuildMedPD $PD
  StrCpy $BuildMedCleanState ${clean}
  StrCpy $BuildMedAdmin $Me
  StrCpy $BuildMedTestSid $Me
  !ifdef ELEVATED
    StrCpy $BuildMedTestSid ""
  !endif
  Call BuildMedSetUpMachineFolders
!macroend

; Runs BuildMedPrepareInstallDir on one fixture folder.
!macro RunPrepInstDir dir
  StrCpy $BuildMedInstDir "${dir}"
  StrCpy $BuildMedPF $PF
  StrCpy $BuildMedAdmin $Me
  StrCpy $BuildMedTestSid $Me
  !ifdef ELEVATED
    StrCpy $BuildMedTestSid ""
  !endif
  StrCpy $BuildMedMainExe "BuildMed Hub.exe"
  Call BuildMedPrepareInstallDir
!macroend

; Sets a >1024-char protected SDDL (exceeding NSIS_MAX_STRLEN) on $0 with
; $Me Full and 35 harmless FR ACEs for distinct untrusted SIDs. Out: $0 = 1 on
; success.
Function TestSetLongNarrowSddl
  Exch $0 ; path
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  System::Alloc 8192
  Pop $1
  StrCpy $2 "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)"
  System::Call 'kernel32::lstrcpyW(p r1, w r2)'
  StrCpy $3 2001
  ${DoWhile} $3 <= 2035
    StrCpy $2 "(A;;FR;;;S-1-5-21-1-2-3-$3)"
    System::Call 'kernel32::lstrcatW(p r1, w r2)'
    IntOp $3 $3 + 1
  ${Loop}
  StrCpy $4 0
  System::Call 'advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(p r1, i 1, *p .r4, p 0)i.r5'
  System::Free $1
  ${If} $5 <> 0
    System::Call 'advapi32::SetFileSecurityW(w r0, i 0x80000004, p r4)i.r0'
    System::Call 'kernel32::LocalFree(p r4)'
    ${IfThen} $0 <> 0 ${|} StrCpy $0 1 ${|}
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

; Tests BuildMedCheckDacl directly on the DACL parsed from an SDDL string.
; Stack in: SDDL, allowed mask, includeIO (top). Out: BuildMedCheckDacl's
; result ("" or reason) on top.
Function TestCheckDaclSddl
  Pop $R5 ; includeIO
  Pop $R4 ; allowed
  Exch $0 ; SDDL
  Push $1
  Push $2
  Push $3
  Push $4
  StrCpy $1 0
  System::Call 'advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(w r0, i 1, *p .r1, p 0)i.r2'
  ${If} $2 = 0
    StrCpy $0 "<bad sddl>"
  ${Else}
    StrCpy $2 0 ; present
    StrCpy $3 0 ; dacl
    StrCpy $4 0 ; defaulted
    System::Call 'advapi32::GetSecurityDescriptorDacl(p r1, *i .r2, *p .r3, *i .r4)i.r4'
    ${If} $4 = 0
    ${OrIf} $2 = 0
      StrCpy $0 "<no dacl>"
    ${Else}
      Push $3
      Push $R4
      Push $R5
      Call BuildMedCheckDacl
      Pop $0
    ${EndIf}
    System::Call 'kernel32::LocalFree(p r1)'
  ${EndIf}
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

!macro CheckDaclPass label sddl allow io
  Push "${sddl}"
  Push ${allow}
  Push ${io}
  Call TestCheckDaclSddl
  Pop $R2
  ${If} $R2 == ""
    FileWrite $Results "pass  dacl   ${label}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  dacl   ${label}  reason=<$R2>$\r$\n"
  ${EndIf}
!macroend

!macro CheckDaclFail label sddl allow io needle
  Push "${sddl}"
  Push ${allow}
  Push ${io}
  Call TestCheckDaclSddl
  Pop $R2
  System::Call 'kernel32::FindStringOrdinal(i 0, w R2, i -1, w "${needle}", i -1, i 1)i.R3'
  ${If} $R2 != ""
  ${AndIf} $R3 >= 0
    FileWrite $Results "pass  dacl   ${label}  [$R2]$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  dacl   ${label}  reason=<$R2> expected ${needle}$\r$\n"
  ${EndIf}
!macroend

; Setup must succeed, with `rewrites` folders rewritten.
!macro ExpectOk label rewrites
  ${If} $R1 == ""
  ${AndIf} $BuildMedRewrites = ${rewrites}
    FileWrite $Results "pass  ${label}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  ${label}  reason=$R1 rewrites=$BuildMedRewrites (expected ${rewrites})$\r$\n"
  ${EndIf}
!macroend

; Setup must stop, with a reason that contains `needle` (ordinal, no case).
!macro ExpectStop label needle
  System::Call 'kernel32::FindStringOrdinal(i 0, w R1, i -1, w "${needle}", i -1, i 1)i.R2'
  ${If} $R1 != ""
  ${AndIf} $R2 >= 0
    FileWrite $Results "pass  ${label}  [$R1]$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  ${label}  reason=<$R1> expected it to mention ${needle}$\r$\n"
  ${EndIf}
!macroend

!macro ExpectSddl path expect
  StrCpy $R0 "${path}"
  Call TestSddl
  ${If} $R2 S== "${expect}"
    FileWrite $Results "pass  acl    ${path}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  acl    ${path}$\r$\n      got      $R2$\r$\n      expected ${expect}$\r$\n"
  ${EndIf}
!macroend

!macro ExpectExists path want
  ${If} ${FileExists} "${path}"
    StrCpy $R2 1
  ${Else}
    StrCpy $R2 0
  ${EndIf}
  ${If} $R2 = ${want}
    FileWrite $Results "pass  exists=${want}  ${path}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  exists=$R2 (expected ${want})  ${path}$\r$\n"
  ${EndIf}
!macroend

!macro ExpectLeft needle want
  System::Call 'kernel32::FindStringOrdinal(i 0, w "$BuildMedLeft", i -1, w "${needle}", i -1, i 1)i.R2'
  ${If} $R2 >= 0
    StrCpy $R2 1
  ${Else}
    StrCpy $R2 0
  ${EndIf}
  ${If} $R2 = ${want}
    FileWrite $Results "pass  left=${want}  ${needle}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  left=$R2 (expected ${want})  ${needle}  [$BuildMedLeft]$\r$\n"
  ${EndIf}
!macroend

; Fresh fixture roots: "pf" and "pd" stand in for Program Files and
; ProgramData.
!macro FreshRoots
  RMDir /r "$Fixtures\pf"
  RMDir /r "$Fixtures\pd"
  CreateDirectory "$Fixtures\pf"
  CreateDirectory "$Fixtures\pd"
  !ifdef ELEVATED
    ; Like the real Program Files and ProgramData: only SYSTEM and
    ; Administrators have more than read. %TEMP% grants its user full
    ; control, which setup would rightly refuse in every folder made here.
    !insertmacro SetSddl "$Fixtures\pf" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)"
    !insertmacro SetSddl "$Fixtures\pd" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)"
  !endif
!macroend

!macro Mklink args
  nsExec::Exec 'cmd.exe /c mklink ${args}'
  Pop $R2
  ${If} $R2 <> 0
    IntOp $Failures $Failures + 1
    FileWrite $Results `FAIL  fixture: mklink ${args}$\r$\n`
  ${EndIf}
!macroend

; The current user's SID, as a string.
Function TestMySid
  Push $0
  Push $1
  Push $2
  Push $3
  System::Call 'advapi32::OpenProcessToken(p -1, i 8, *p .r1)i.r0'
  System::Alloc 256
  Pop $2
  System::Call 'advapi32::GetTokenInformation(p r1, i 1, p r2, i 256, *i .r3)i.r0'
  System::Call '*$2(p .r3)'
  Push $3
  Call BuildMedSidString
  Pop $0
  System::Free $2
  System::Call 'kernel32::CloseHandle(p r1)'
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

Section
  ; Helper mode: hold a folder open with share 0 for 400 ms, then close it
  ; (used by the transient sharing-violation retry test).
  ${GetParameters} $R1
  ClearErrors
  ${GetOptions} $R1 "/hold=" $R0
  ${IfNot} ${Errors}
    System::Call 'kernel32::CreateFileW(w R0, i 0x80000000, i 0, p 0, i 3, i 0x02000000, p 0)p.R6'
    ${If} $R6 <> -1
      Sleep 400
      System::Call 'kernel32::CloseHandle(p R6)'
    ${EndIf}
    Return
  ${EndIf}

  StrCpy $Failures 0
  FileOpen $Results "$EXEDIR\machine-folders-results.txt" w
  Call TestMySid
  Pop $Me
  !ifdef ELEVATED
    ; Existing-install fixtures need Administrators as owner. Even elevated,
    ; Windows can default to the individual account (as on the CI runner).
    ; Set TokenOwner on this test process only, before creating fixtures.
    System::Call 'advapi32::OpenProcessToken(p -1, i 0x80, *p .r1)i.r0 ?e' ; TOKEN_ADJUST_DEFAULT
    Pop $3
    ${If} $0 <> 0
      System::Call 'advapi32::ConvertStringSidToSidW(w "${BM_SID_ADMINS}", *p .r2)i.r0 ?e'
      Pop $3
      ${If} $0 <> 0
        System::Call 'advapi32::SetTokenInformation(p r1, i 4, *p r2, i ${NSIS_PTR_SIZE})i.r0 ?e'
        Pop $3
        System::Call 'kernel32::LocalFree(p r2)'
      ${EndIf}
      System::Call 'kernel32::CloseHandle(p r1)'
    ${EndIf}
    ${If} $0 = 0
      FileWrite $Results "FAIL  fixture: can't set default owner to Administrators (error $3)$\r$\n"
      FileClose $Results
      SetErrorLevel 1
      Return
    ${EndIf}
    StrCpy $Me "BA"
  !endif
  StrCpy $R8 "O:$Me" ; kept for the whole test: "$R8D:..." is owner and DACL
  GetTempFileName $Fixtures
  Delete $Fixtures
  CreateDirectory $Fixtures
  StrCpy $PF "$Fixtures\pf"
  StrCpy $PD "$Fixtures\pd"

  ; What the table gives each folder, written out here rather than taken
  ; from the code under test.
  !define HEAD "$R8D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)"
  !define WANT_PARENT "${HEAD}(A;OICI;0x1200a9;;;BU)"
  !define WANT_LIBRARY "${HEAD}(A;;0x1200ad;;;BU)(A;OICIIO;0x1301bf;;;BU)(A;OICIIO;0x1301bf;;;OW)"
  !define WANT_STORE "${HEAD}(A;;0x1200ab;;;BU)(A;OIIO;0x1301bf;;;BU)(A;OIIO;0x1301bf;;;OW)"
  !define WANT_TRUST "${HEAD}(A;OICI;FR;;;BU)"

  ; --- A fresh machine: every folder created with its final ACL.
  !insertmacro FreshRoots
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "fresh: creates every folder" 0
  !insertmacro ExpectSddl "$PF\BuildMed" "${WANT_PARENT}"
  !insertmacro ExpectSddl "$PF\BuildMed\Library" "${WANT_LIBRARY}"
  !insertmacro ExpectSddl "$PD\BuildMed" "${WANT_PARENT}"
  !insertmacro ExpectSddl "$PD\BuildMed\Hub" "${WANT_PARENT}"
  !insertmacro ExpectSddl "$PD\BuildMed\Hub\state" "${WANT_PARENT}"
  !insertmacro ExpectSddl "$PD\BuildMed\Hub\state\index" "${WANT_STORE}"
  !insertmacro ExpectSddl "$PD\BuildMed\Hub\state\locks" "${WANT_STORE}"
  !insertmacro ExpectSddl "$PD\BuildMed\Hub\trust" "${WANT_TRUST}"

  ; --- Run again (reinstall, update): nothing to change, products stay.
  CreateDirectory "$PF\BuildMed\Library\medsim\builds"
  FileOpen $0 "$PF\BuildMed\Library\medsim\receipt.json" w
  FileClose $0
  FileOpen $0 "$PD\BuildMed\Hub\state\index\index.json" w
  FileClose $0
  FileOpen $0 "$PD\BuildMed\Hub\state\locks\medsim.lock" w
  FileClose $0
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "again: leaves matching folders alone" 0
  !insertmacro ExpectExists "$PF\BuildMed\Library\medsim\receipt.json" 1
  !insertmacro ExpectExists "$PD\BuildMed\Hub\state\index\index.json" 1
  !insertmacro ExpectExists "$PD\BuildMed\Hub\state\locks\medsim.lock" 1
  ; A product folder inherits Modify for Users and OWNER RIGHTS.
  StrCpy $R0 "$PF\BuildMed\Library\medsim"
  Call TestSddl
  ${If} $R2 S== "$R8D:(A;OICIID;FA;;;SY)(A;OICIID;FA;;;$Me)(A;OICIID;0x1301bf;;;BU)(A;OICIID;0x1301bf;;;OW)"
    FileWrite $Results "pass  acl    product folder inherits Modify$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  acl    product folder: $R2$\r$\n"
  ${EndIf}

  ; --- An existing folder narrower than the table, with a CREATOR OWNER
  ; entry inherited from Program Files, is rewritten through its handle; its
  ; child keeps its own ACL (nothing propagates by name).
  !insertmacro FreshRoots
  CreateDirectory "$PF\BuildMed\Library\old"
  !insertmacro SetSddl "$PF\BuildMed" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;0x1200a9;;;BU)(A;OICIIO;GA;;;CO)"
  !insertmacro SetSddl "$PF\BuildMed\Library" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICIIO;GA;;;BU)(D;;FA;;;WD)"
  !insertmacro SetSddl "$PF\BuildMed\Library\old" "D:P(A;OICI;FA;;;$Me)"
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "existing: inherit-only and deny ACEs don't count; rewritten" 2
  !insertmacro ExpectSddl "$PF\BuildMed" "${WANT_PARENT}"
  !insertmacro ExpectSddl "$PF\BuildMed\Library" "${WANT_LIBRARY}"
  !insertmacro ExpectSddl "$PF\BuildMed\Library\old" "$R8D:P(A;OICI;FA;;;$Me)"

  ; --- Existing folders that give untrusted principals too much: setup
  ; stops, names the folder, and leaves it as it was.
  !macro TooWide label folder sddl needle
    !insertmacro FreshRoots
    CreateDirectory "${folder}"
    !insertmacro SetSddl "${folder}" "${sddl}"
    StrCpy $R0 "${folder}"
    Call TestSddl
    StrCpy $R3 $R2
    !insertmacro RunSetup 1
    !insertmacro ExpectStop "${label}" "${needle}"
    StrCpy $R0 "${folder}"
    Call TestSddl
    ${If} $R2 S== $R3
      FileWrite $Results "pass  unchanged  ${folder}$\r$\n"
    ${Else}
      IntOp $Failures $Failures + 1
      FileWrite $Results "FAIL  changed  ${folder}: $R2$\r$\n"
    ${EndIf}
  !macroend
  !insertmacro TooWide "Library: Users full control" "$PF\BuildMed\Library" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;FA;;;BU)" "$PF\BuildMed\Library"
  !insertmacro TooWide "Library: generic all, mapped" "$PF\BuildMed\Library" "D:P(A;OICI;FA;;;$Me)(A;;GA;;;AU)" "S-1-5-11"
  !insertmacro TooWide "Library: conditional (callback) ACE counts" "$PF\BuildMed\Library" "D:P(A;OICI;FA;;;$Me)(XA;;FA;;;WD;(Member_of {SID(BA)}))" "S-1-1-0"
  !insertmacro TooWide "ProgramData\BuildMed: Users may create files" "$PD\BuildMed" "D:P(A;OICI;FA;;;$Me)(A;OICI;0x1200a9;;;BU)(A;CI;0x116;;;BU)" "$PD\BuildMed"
  !insertmacro TooWide "state: Users may create folders" "$PD\BuildMed\Hub\state" "D:P(A;OICI;FA;;;$Me)(A;;0x1200ad;;;BU)" "state"
  !insertmacro TooWide "index: Users may delete children" "$PD\BuildMed\Hub\state\index" "D:P(A;OICI;FA;;;$Me)(A;;0x1200eb;;;BU)" "index"
  !insertmacro TooWide "trust: Users may traverse and write" "$PD\BuildMed\Hub\trust" "D:P(A;OICI;FA;;;$Me)(A;;0x1200ab;;;BU)" "trust"
  !insertmacro TooWide "trust: a named account counts too" "$PD\BuildMed\Hub\trust" "D:P(A;OICI;FA;;;$Me)(A;;WD;;;S-1-5-21-1-2-3-1001)" "S-1-5-21-1-2-3-1001"
  !insertmacro TooWide "Hub: null DACL" "$PD\BuildMed\Hub" "D:NO_ACCESS_CONTROL" "no access list"

  ; --- Reparse points are refused, never followed, and their targets
  ; aren't touched.
  !insertmacro FreshRoots
  CreateDirectory "$Fixtures\elsewhere"
  CreateDirectory "$PF\BuildMed"
  !insertmacro Mklink '/J "$PF\BuildMed\Library" "$Fixtures\elsewhere"'
  StrCpy $R0 "$Fixtures\elsewhere"
  Call TestSddl
  StrCpy $R3 $R2
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "Library is a junction" "Library"
  StrCpy $R0 "$Fixtures\elsewhere"
  Call TestSddl
  ${If} $R2 S== $R3
    FileWrite $Results "pass  junction target unchanged$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  junction target changed: $R2$\r$\n"
  ${EndIf}
  !insertmacro ExpectExists "$Fixtures\elsewhere\*.*" 1
  RMDir "$PF\BuildMed\Library"

  !insertmacro FreshRoots
  !insertmacro Mklink '/J "$PD\BuildMed" "$Fixtures\elsewhere"'
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "ProgramData\BuildMed is a junction" "$PD\BuildMed"
  !insertmacro ExpectExists "$Fixtures\elsewhere\Hub" 0
  RMDir "$PD\BuildMed"

  ; A junction above the roots: the walk from the volume root refuses it.
  !insertmacro FreshRoots
  !insertmacro Mklink '/J "$Fixtures\pdlink" "$PD"'
  StrCpy $BuildMedPF $PF
  StrCpy $BuildMedPD "$Fixtures\pdlink"
  StrCpy $BuildMedCleanState 1
  StrCpy $BuildMedAdmin $Me
  StrCpy $BuildMedTestSid $Me
  !ifdef ELEVATED
    StrCpy $BuildMedTestSid ""
  !endif
  Call BuildMedSetUpMachineFolders
  !insertmacro ExpectStop "a junction in the root's path" "pdlink"
  !insertmacro ExpectExists "$PD\BuildMed" 0
  RMDir "$Fixtures\pdlink"

  ; A file where a folder should be.
  !insertmacro FreshRoots
  FileOpen $0 "$PD\BuildMed" w
  FileClose $0
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "a file named BuildMed" "$PD\BuildMed"
  Delete "$PD\BuildMed"

  ; --- After setting permissions: the protected folders hold only what setup
  ; made.
  !insertmacro FreshRoots
  !insertmacro RunSetup 1
  CreateDirectory "$PD\BuildMed\Hub\state\extra"
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "state holds an unexpected folder" "extra"
  RMDir "$PD\BuildMed\Hub\state\extra"
  FileOpen $0 "$PF\BuildMed\notes.txt" w
  FileClose $0
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "ProgramFiles\BuildMed holds an unexpected file" "notes.txt"
  Delete "$PF\BuildMed\notes.txt"
  ; Names are compared as NTFS does: without case, but ordinal.
  RMDir "$PD\BuildMed\Hub\state\locks"
  CreateDirectory "$PD\BuildMed\Hub\state\LOCKS"
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "state\LOCKS is state\locks (new, so rewritten)" 1
  ; A hard link and a junction in trust\.
  FileOpen $0 "$Fixtures\protected.txt" w
  FileClose $0
  !insertmacro Mklink '/H "$PD\BuildMed\Hub\trust\root.json" "$Fixtures\protected.txt"'
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "a hard link in trust" "hard link"
  Delete "$PD\BuildMed\Hub\trust\root.json"
  !insertmacro Mklink '/J "$PD\BuildMed\Hub\trust\roots" "$Fixtures\elsewhere"'
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "a junction in trust" "roots"
  RMDir "$PD\BuildMed\Hub\trust\roots"
  FileOpen $0 "$PD\BuildMed\Hub\trust\root.json" w
  FileClose $0
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "an ordinary file in trust" 0
  ; --- Children of trust\: check their DACLs and their own children (#52).
  ; A file in trust\ granting Users write access stops setup.
  !insertmacro SetSddl "$PD\BuildMed\Hub\trust\root.json" "D:P(A;;FA;;;SY)(A;;FA;;;$Me)(A;;0x120116;;;BU)"
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "trust file with Users write" "root.json"
  Delete "$PD\BuildMed\Hub\trust\root.json"
  ; A subfolder in trust\ with inherit-only Users:F stops setup.
  CreateDirectory "$PD\BuildMed\Hub\trust\sub"
  !insertmacro SetSddl "$PD\BuildMed\Hub\trust\sub" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;;FR;;;BU)(A;OICIIO;FA;;;BU)"
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "trust subfolder with inherit-only Users:F" "sub"
  ; A clean subfolder in trust\ with a nested file granting Users write stops setup.
  !insertmacro SetSddl "$PD\BuildMed\Hub\trust\sub" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;FR;;;BU)"
  FileOpen $0 "$PD\BuildMed\Hub\trust\sub\deep.json" w
  FileClose $0
  !insertmacro SetSddl "$PD\BuildMed\Hub\trust\sub\deep.json" "D:P(A;;FA;;;SY)(A;;FA;;;$Me)(A;;0x120116;;;BU)"
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "nested trust file with Users write" "deep.json"
  ; A clean nested file inside trust\sub\ passes.
  !insertmacro SetSddl "$PD\BuildMed\Hub\trust\sub\deep.json" "D:P(A;;FA;;;SY)(A;;FA;;;$Me)(A;;FR;;;BU)"
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "nested trust subfolder and file with narrow DACLs" 0
  ; --- Ordinal "." and ".." in BuildMedForEachChild: a file named U+2024 in
  ; state\ must NOT be skipped as ".".
  IntFmt $R5 "%c" 0x2024
  FileOpen $0 "$PD\BuildMed\Hub\state\$R5" w
  FileClose $0
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "file named U+2024 in state is caught, not skipped as ." "state"
  Delete "$PD\BuildMed\Hub\state\$R5"

  ; --- state\index\ and state\locks\: users' data is repaired, not trusted.
  !insertmacro FreshRoots
  !insertmacro RunSetup 1
  StrCpy $R9 "$PD\BuildMed\Hub\state\index"
  FileOpen $0 "$R9\index.json" w
  FileClose $0
  FileOpen $0 "$R9\locked-out.json" w
  FileClose $0
  !insertmacro SetSddl "$R9\locked-out.json" "D:P(A;;FA;;;$Me)"
  CreateDirectory "$R9\sub\deeper"
  CreateDirectory "$Fixtures\target"
  FileOpen $0 "$Fixtures\target\keep.txt" w
  FileClose $0
  !insertmacro Mklink '/J "$R9\jn" "$Fixtures\target"'
  !insertmacro Mklink '/H "$R9\hard.json" "$Fixtures\protected.txt"'
  !insertmacro SetSddl "$R9\hard.json" "D:P(A;;FA;;;$Me)(A;;FR;;;BU)"
  FileOpen $0 "$PD\BuildMed\Hub\state\locks\busy.lock" w
  FileClose $0
  !insertmacro SetSddl "$PD\BuildMed\Hub\state\locks\busy.lock" "D:P(A;;FA;;;$Me)"
  FileOpen $0 "$PD\BuildMed\Hub\state\locks\busy.lock" a
  FileOpen $1 "$PD\BuildMed\Hub\state\locks\explicit.lock" w
  FileClose $1
  !insertmacro SetSddl "$PD\BuildMed\Hub\state\locks\explicit.lock" "D:(A;;FA;;;$Me)"

  ; The hard link's other name, as it is before the repair.
  StrCpy $R0 "$Fixtures\protected.txt"
  Call TestSddl
  StrCpy $R7 $R2

  ; No cleaning while a hub runs.
  !insertmacro RunSetup 0
  !insertmacro ExpectOk "state: left alone while a hub runs" 0
  !insertmacro ExpectExists "$R9\locked-out.json" 1
  !insertmacro ExpectExists "$R9\jn" 1

  !insertmacro RunSetup 1
  !insertmacro ExpectOk "state: repaired when no hub runs" 0
  !insertmacro ExpectExists "$R9\index.json" 1
  !insertmacro ExpectExists "$R9\locked-out.json" 0
  !insertmacro ExpectExists "$R9\jn" 0
  !insertmacro ExpectExists "$Fixtures\target\keep.txt" 1
  !insertmacro ExpectExists "$R9\hard.json" 0
  !insertmacro ExpectExists "$Fixtures\protected.txt" 1
  !insertmacro ExpectExists "$PD\BuildMed\Hub\state\locks\explicit.lock" 0
  ; A subfolder with something in it can't go in one step: it is listed.
  !insertmacro ExpectExists "$R9\sub" 1
  !insertmacro ExpectLeft "$R9\sub" 1
  ; Its own ACL, but still open elsewhere: listed, and setup carries on.
  !insertmacro ExpectExists "$PD\BuildMed\Hub\state\locks\busy.lock" 1
  !insertmacro ExpectLeft "busy.lock" 1
  FileClose $0
  ; The hard link's other name: removing the link changed nothing on it.
  StrCpy $R0 "$Fixtures\protected.txt"
  Call TestSddl
  ${If} $R2 S== $R7
    FileWrite $Results "pass  hard link's other name keeps its ACL$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  hard link's other name changed: $R2 (was $R7)$\r$\n"
  ${EndIf}
  RMDir "$R9\sub\deeper"
  !insertmacro RunSetup 1
  !insertmacro ExpectExists "$R9\sub" 0

!ifdef ELEVATED
  ; --- Folders owned by another account: setup stops. Only an elevated
  ; process can give a folder away (SeRestorePrivilege).
  !macro OwnedBy label folder owner needle
    !insertmacro FreshRoots
    CreateDirectory "${folder}"
    Push "SeRestorePrivilege"
    Push 2
    Call BuildMedSetPrivilege
    Pop $R2
    StrCpy $R2 0
    System::Call 'advapi32::ConvertStringSidToSidW(w "${owner}", *p .R3)i.R2'
    System::Call 'advapi32::SetNamedSecurityInfoW(w "${folder}", i 1, i 1, p R3, p 0, p 0, p 0)i.R2'
    System::Call 'kernel32::LocalFree(p R3)'
    Push "SeRestorePrivilege"
    Push 0
    Call BuildMedSetPrivilege
    Pop $R3
    ${If} $R2 <> 0
      IntOp $Failures $Failures + 1
      FileWrite $Results "FAIL  fixture: can't give ${folder} to ${owner} (error $R2)$\r$\n"
    ${EndIf}
    !insertmacro RunSetup 1
    !insertmacro ExpectStop "${label}" "${needle}"
  !macroend
  !insertmacro OwnedBy "ProgramData\BuildMed owned by Users" "$PD\BuildMed" "S-1-5-32-545" "owned by S-1-5-32-545"
  !insertmacro OwnedBy "Library owned by a named account" "$PF\BuildMed\Library" "S-1-5-21-1-2-3-1001" "owned by S-1-5-21-1-2-3-1001"
  !insertmacro OwnedBy "trust owned by TrustedInstaller" "$PD\BuildMed\Hub\trust" "${BM_SID_TRUSTED_INSTALLER}" "owned by"
  ; A folder whose DACL shuts Administrators out is still checked and fixed:
  ; the backup privileges open it.
  !insertmacro FreshRoots
  CreateDirectory "$PD\BuildMed\Hub\state"
  !insertmacro SetSddl "$PD\BuildMed\Hub\state" "D:P(A;OICI;FA;;;SY)"
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "state shutting Administrators out: opened and rewritten" 3
  !insertmacro ExpectSddl "$PD\BuildMed\Hub\state" "${WANT_PARENT}"
!endif

  ; --- The walk from the volume root looks at every component, even one
  ; NSIS's linguistic != would take for nothing (a lone soft hyphen).
  IntFmt $R5 "%c" 0xAD ; U+00AD, built at run time
  CreateDirectory "$Fixtures\shy"
  FileOpen $0 "$Fixtures\shy\$R5" w
  FileClose $0
  StrCpy $R0 "$Fixtures\shy\$R5"
  Call BuildMedOpenPath
  ${If} $R1 != ""
    FileWrite $Results "pass  walk checks a soft-hyphen component  [$R1]$\r$\n"
  ${Else}
    System::Call 'ntdll::NtClose(p $BMNtHandle)'
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  walk accepted a file named with a soft hyphen$\r$\n"
  ${EndIf}
  Delete "$Fixtures\shy\$R5"
  CreateDirectory "$Fixtures\shy\$R5"
  StrCpy $R0 "$Fixtures\shy\$R5"
  Call BuildMedOpenPath
  ${If} $R1 == ""
    System::Call 'ntdll::NtClose(p $BMNtHandle)'
    FileWrite $Results "pass  walk opens a soft-hyphen folder$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  walk refused a soft-hyphen folder: $R1$\r$\n"
  ${EndIf}

  ; --- A user holding a machine folder open with no sharing can't stop
  ; setup: its folder handles ask for no right that counts for sharing.
  !insertmacro FreshRoots
  !insertmacro RunSetup 1
  ; GENERIC_READ, share 0, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS.
  System::Call 'kernel32::CreateFileW(w "$PF\BuildMed\Library", i 0x80000000, i 0, p 0, i 3, i 0x02000000, p 0)p.R6'
  ${If} $R6 = -1
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  fixture: can't hold Library open$\r$\n"
  ${EndIf}
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "Library held open with no sharing" 0
  System::Call 'kernel32::CloseHandle(p R6)'
  ; A transient holder (400 ms) on trust\ succeeds after retrying.
  Exec '"$EXEPATH" /hold="$PD\BuildMed\Hub\trust"'
  Sleep 100
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "trust held open transiently: retries and succeeds" 0
  ; A persistent holder on a protected folder setup must list still stops it.
  System::Call 'kernel32::CreateFileW(w "$PD\BuildMed\Hub\trust", i 0x80000000, i 0, p 0, i 3, i 0x02000000, p 0)p.R6'
  ${If} $R6 = -1
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  fixture: can't hold trust open$\r$\n"
  ${EndIf}
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "trust held open with no sharing" "another program has it open"
  System::Call 'kernel32::CloseHandle(p R6)'

  ; --- Very long existing DACL (>= NSIS_MAX_STRLEN): BuildMedSddlOf returns
  ; <TOO_LONG> instead of "", so setup rewrites it rather than stopping (#52).
  !insertmacro FreshRoots
  !insertmacro RunSetup 1
  Push "$PD\BuildMed\Hub\state"
  Call TestSetLongNarrowSddl
  Pop $R2
  ${If} $R2 <> 1
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  fixture: can't set long narrow SDDL$\r$\n"
  ${EndIf}
  !insertmacro RunSetup 1
  !insertmacro ExpectOk "very long narrow DACL on state: rewritten cleanly" 1
  !insertmacro ExpectSddl "$PD\BuildMed\Hub\state" "${WANT_PARENT}"

  ; --- Ordinal "." and ".." in BuildMedOpenPath: ".<soft hyphen>" is a real
  ; folder name, not ".", so the handle walk must accept it (#52).
  IntFmt $R5 "%c" 0xAD
  CreateDirectory "$Fixtures\dotshy\.$R5"
  StrCpy $R0 "$Fixtures\dotshy\.$R5"
  Call BuildMedOpenPath
  ${If} $R1 == ""
    System::Call 'ntdll::NtClose(p $BMNtHandle)'
    FileWrite $Results "pass  walk opens a .<soft hyphen> folder$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  walk refused a .<soft hyphen> folder: $R1$\r$\n"
  ${EndIf}

  ; --- Object ACEs (types 5 and 11) in BuildMedCheckDacl (#52).
  StrCpy $BuildMedTestSid $Me
  !ifdef ELEVATED
    StrCpy $BuildMedTestSid ""
  !endif
  !define G1 "bf967aba-0de6-11d0-a285-00aa003049e2"
  !define G2 "bf967a86-0de6-11d0-a285-00aa003049e2"
  !insertmacro CheckDaclFail "type 5 (OA), 0 GUIDs, untrusted" "D:P(OA;;FA;;;WD)" ${BM_ALLOW_PARENT} 0 "S-1-1-0"
  !insertmacro CheckDaclFail "type 5 (OA), ObjectType GUID, untrusted" "D:P(OA;;FA;${G1};;WD)" ${BM_ALLOW_PARENT} 0 "S-1-1-0"
  !insertmacro CheckDaclFail "type 5 (OA), InheritedObjectType GUID, untrusted" "D:P(OA;;FA;;${G2};WD)" ${BM_ALLOW_PARENT} 0 "S-1-1-0"
  !insertmacro CheckDaclFail "type 5 (OA), both GUIDs, untrusted" "D:P(OA;;FA;${G1};${G2};WD)" ${BM_ALLOW_PARENT} 0 "S-1-1-0"
  !insertmacro CheckDaclPass "type 5 (OA), both GUIDs, trusted SY" "D:P(OA;;FA;${G1};${G2};SY)" ${BM_ALLOW_PARENT} 0
  !insertmacro CheckDaclPass "type 5 (OA), both GUIDs, inherit-only skipped" "D:P(OA;OICIIO;FA;${G1};${G2};WD)" ${BM_ALLOW_PARENT} 0
  !insertmacro CheckDaclFail "type 5 (OA), both GUIDs, inherit-only checked" "D:P(OA;OICIIO;FA;${G1};${G2};WD)" ${BM_ALLOW_PARENT} 1 "S-1-1-0"
  !insertmacro CheckDaclFail "type 11 (ZA), 0 GUIDs, untrusted" "D:P(ZA;;FA;;;WD;(Member_of {SID(BA)}))" ${BM_ALLOW_PARENT} 0 "S-1-1-0"
  !insertmacro CheckDaclFail "type 11 (ZA), both GUIDs, untrusted" "D:P(ZA;;FA;${G1};${G2};WD;(Member_of {SID(BA)}))" ${BM_ALLOW_PARENT} 0 "S-1-1-0"
  !insertmacro CheckDaclPass "type 11 (ZA), both GUIDs, trusted BA" "D:P(ZA;;FA;${G1};${G2};BA;(Member_of {SID(BA)}))" ${BM_ALLOW_PARENT} 0

  ; --- BuildMedHubRunning (#52): missing/not-running exe -> 0, running exe -> 1.
  Push "$Fixtures\not-running-hub.exe"
  Call BuildMedHubRunning
  Pop $R2
  ${If} $R2 = 0
    FileWrite $Results "pass  BuildMedHubRunning: non-running exe -> 0$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  BuildMedHubRunning: non-running exe -> $R2$\r$\n"
  ${EndIf}
  Push "$EXEPATH"
  Call BuildMedHubRunning
  Pop $R2
  ${If} $R2 = 1
    FileWrite $Results "pass  BuildMedHubRunning: running exe -> 1$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  BuildMedHubRunning: running exe -> $R2$\r$\n"
  ${EndIf}

  ; --- Recursive handle-based trust\ removal (BuildMedRemoveTrustAt, #52).
  !insertmacro FreshRoots
  !insertmacro RunSetup 1
  CreateDirectory "$PD\BuildMed\Hub\trust\roots"
  FileOpen $0 "$PD\BuildMed\Hub\trust\anchor.json" w
  FileClose $0
  FileOpen $0 "$PD\BuildMed\Hub\trust\roots\1.json" w
  FileClose $0
  SetFileAttributes "$PD\BuildMed\Hub\trust\roots\1.json" READONLY
  CreateDirectory "$Fixtures\trust_jn_target"
  FileOpen $0 "$Fixtures\trust_jn_target\keep.txt" w
  FileClose $0
  !insertmacro Mklink '/J "$PD\BuildMed\Hub\trust\link" "$Fixtures\trust_jn_target"'
  StrCpy $R0 $PD
  Call BuildMedRemoveTrustAt
  ${If} $R1 == ""
    FileWrite $Results "pass  remove trust: recursive by handle succeeded$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  remove trust: $R1$\r$\n"
  ${EndIf}
  !insertmacro ExpectExists "$PD\BuildMed\Hub\trust" 0
  !insertmacro ExpectExists "$Fixtures\trust_jn_target\keep.txt" 1
  ; Removing again when already absent succeeds cleanly.
  StrCpy $R0 $PD
  Call BuildMedRemoveTrustAt
  ${If} $R1 == ""
    FileWrite $Results "pass  remove trust: absent trust\ is a no-op$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  remove trust (absent): $R1$\r$\n"
  ${EndIf}
  ; An empty directory just beyond the recursion limit must still be left
  ; in place. Merely skipping descent would let disposition delete it.
  !insertmacro FreshRoots
  !insertmacro RunSetup 1
  StrCpy $R9 "$PD\BuildMed\Hub\trust"
  ${For} $0 1 33
    StrCpy $R9 "$R9\d"
    CreateDirectory "$R9"
  ${Next}
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "trust: depth 33 refused" "nested too deeply"
  StrCpy $R0 $PD
  Call BuildMedRemoveTrustAt
  !insertmacro ExpectStop "remove trust: depth 33 refused" "Left in place"
  !insertmacro ExpectExists "$R9" 1
  ; A junction at Hub\ stops removal and leaves the target's trust\ untouched.
  !insertmacro FreshRoots
  CreateDirectory "$Fixtures\hub_real\trust"
  FileOpen $0 "$Fixtures\hub_real\trust\keep.json" w
  FileClose $0
  CreateDirectory "$PD\BuildMed"
  !insertmacro Mklink '/J "$PD\BuildMed\Hub" "$Fixtures\hub_real"'
  StrCpy $R0 $PD
  Call BuildMedRemoveTrustAt
  !insertmacro ExpectStop "remove trust: junction at Hub\ refused" "Left in place"
  !insertmacro ExpectExists "$Fixtures\hub_real\trust\keep.json" 1
  RMDir "$PD\BuildMed\Hub"

  ; --- Install folder by handle (BuildMedPrepareInstallDir, #45 + #52).
  ; 1. Missing folder: created with final SD.
  !insertmacro FreshRoots
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  ${If} $R1 == ""
  ${AndIf} $BuildMedInstDirRewritten = 0
    FileWrite $Results "pass  instdir: missing folder created with final SD$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  instdir: missing folder reason=<$R1> rewritten=$BuildMedInstDirRewritten$\r$\n"
  ${EndIf}
  !insertmacro ExpectSddl "$PF\BuildMed Hub" "${WANT_PARENT}"

  ; 2. Existing empty folder with narrow DACL + CREATOR OWNER: rewritten through handle.
  !insertmacro FreshRoots
  CreateDirectory "$PF\BuildMed Hub"
  !insertmacro SetSddl "$PF\BuildMed Hub" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;0x1200a9;;;BU)(A;OICIIO;GA;;;CO)"
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  ${If} $R1 == ""
  ${AndIf} $BuildMedInstDirRewritten = 1
    FileWrite $Results "pass  instdir: existing empty narrow folder rewritten$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  instdir: existing empty narrow reason=<$R1> rewritten=$BuildMedInstDirRewritten$\r$\n"
  ${EndIf}
  !insertmacro ExpectSddl "$PF\BuildMed Hub" "${WANT_PARENT}"

  ; Upgrade from a Program Files ACL with extra package and servicing
  ; entries. Let Windows inherit both grants from the fixture parent.
  !insertmacro FreshRoots
  !insertmacro SetSddl "$PF" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;0x1200a9;;;BU)(A;OICI;0x1200a9;;;S-1-15-2-1)(A;OICI;FA;;;${BM_SID_TRUSTED_INSTALLER})"
  CreateDirectory "$PF\BuildMed Hub"
  FileOpen $0 "$PF\BuildMed Hub\BuildMed Hub.exe" w
  FileClose $0
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  ${If} $R1 == ""
  ${AndIf} $BuildMedInstDirRewritten = 1
    FileWrite $Results "pass  instdir: upgrade without uninstall.exe normalises the folder DACL$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  instdir: upgrade reason=<$R1> rewritten=$BuildMedInstDirRewritten$\r$\n"
  ${EndIf}
  !insertmacro ExpectSddl "$PF\BuildMed Hub" "${WANT_PARENT}"
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  ${If} $R1 == ""
  ${AndIf} $BuildMedInstDirRewritten = 0
    FileWrite $Results "pass  instdir: upgrade with matching descriptor needs no rewrite$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  instdir: matching descriptor reason=<$R1> rewritten=$BuildMedInstDirRewritten$\r$\n"
  ${EndIf}
  CreateDirectory "$PF\BuildMed Hub\uninstall.exe"
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir: uninstaller is a directory" "uninstall.exe isn't a regular file"
  Delete "$PF\BuildMed Hub\BuildMed Hub.exe"
  CreateDirectory "$PF\BuildMed Hub\BuildMed Hub.exe"
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir: hub is a directory" "BuildMed Hub.exe isn't a regular file"

  ; 3. Existing empty folder with Users:F: refused and left unchanged.
  !insertmacro FreshRoots
  CreateDirectory "$PF\BuildMed Hub"
  !insertmacro SetSddl "$PF\BuildMed Hub" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;FA;;;BU)"
  StrCpy $R0 "$PF\BuildMed Hub"
  Call TestSddl
  StrCpy $R3 $R2
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir: existing empty folder with Users:F refused" "BuildMed Hub"
  !insertmacro ExpectStop "instdir: unsafe folder names the administrator action" "An administrator must fix or delete that folder"
  StrCpy $R0 "$PF\BuildMed Hub"
  Call TestSddl
  ${If} $R2 S== $R3
    FileWrite $Results "pass  instdir: refused folder left unchanged$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  instdir: refused folder changed: $R2$\r$\n"
  ${EndIf}

  ; 4. Existing empty folder with very long narrow SDDL: rewritten cleanly.
  !insertmacro FreshRoots
  CreateDirectory "$PF\BuildMed Hub"
  Push "$PF\BuildMed Hub"
  Call TestSetLongNarrowSddl
  Pop $R2
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  ${If} $R1 == ""
  ${AndIf} $BuildMedInstDirRewritten = 1
    FileWrite $Results "pass  instdir: existing empty folder with very long SDDL rewritten$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  instdir: very long SDDL reason=<$R1> rewritten=$BuildMedInstDirRewritten$\r$\n"
  ${EndIf}
  !insertmacro ExpectSddl "$PF\BuildMed Hub" "${WANT_PARENT}"

  ; 5. Install folder is a junction: refused, target unchanged.
  !insertmacro FreshRoots
  CreateDirectory "$Fixtures\inst_target"
  !insertmacro Mklink '/J "$PF\BuildMed Hub" "$Fixtures\inst_target"'
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir: junction refused" "link or junction"
  RMDir "$PF\BuildMed Hub"

  ; 6. Existing non-empty folder without main exe: refused.
  !insertmacro FreshRoots
  CreateDirectory "$PF\BuildMed Hub"
  !insertmacro SetSddl "$PF\BuildMed Hub" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;0x1200a9;;;BU)"
  FileOpen $0 "$PF\BuildMed Hub\other.txt" w
  FileClose $0
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir: non-empty without main exe refused" "already has other files"

  ; 7. Existing valid install (main exe, uninstall.exe, narrow subfolder): accepted.
  !insertmacro FreshRoots
  CreateDirectory "$PF\BuildMed Hub"
  !insertmacro SetSddl "$PF\BuildMed Hub" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;0x1200a9;;;BU)"
  FileOpen $0 "$PF\BuildMed Hub\BuildMed Hub.exe" w
  FileClose $0
  FileOpen $0 "$PF\BuildMed Hub\uninstall.exe" w
  FileClose $0
  CreateDirectory "$PF\BuildMed Hub\resources"
  FileOpen $0 "$PF\BuildMed Hub\resources\ok.txt" w
  FileClose $0
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  ${If} $R1 == ""
    FileWrite $Results "pass  instdir: valid existing install accepted$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  instdir: valid existing install reason=<$R1>$\r$\n"
  ${EndIf}

  ; 8. Existing install with subfolder having inherit-only Users:F: refused.
  !insertmacro SetSddl "$PF\BuildMed Hub\resources" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;;0x1200a9;;;BU)(A;OICIIO;FA;;;BU)"
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir: existing install subfolder inherit-only Users:F refused" "resources"
  !insertmacro SetSddl "$PF\BuildMed Hub\resources" "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$Me)(A;OICI;0x1200a9;;;BU)"

  ; 9. Existing install with a file granting Users write: refused.
  !insertmacro SetSddl "$PF\BuildMed Hub\resources\ok.txt" "D:P(A;;FA;;;SY)(A;;FA;;;$Me)(A;;0x120116;;;BU)"
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir: existing install file with Users write refused" "ok.txt"
  !insertmacro SetSddl "$PF\BuildMed Hub\resources\ok.txt" "D:P(A;;FA;;;SY)(A;;FA;;;$Me)(A;;0x1200a9;;;BU)"

  ; 10. Existing install with a hard link inside: refused.
  FileOpen $0 "$Fixtures\inst_hl_target.txt" w
  FileClose $0
  !insertmacro Mklink '/H "$PF\BuildMed Hub\hard.dll" "$Fixtures\inst_hl_target.txt"'
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir: existing install hard link refused" "hard link"
  Delete "$PF\BuildMed Hub\hard.dll"

  ; 11. Volume + file ID collision with $PF\BuildMed (catches short-name aliases, #52).
  !insertmacro FreshRoots
  !insertmacro RunSetup 1
  !insertmacro RunPrepInstDir "$PF\BuildMed"
  !insertmacro ExpectStop "instdir: same volume+file ID as BuildMed refused" "same folder"
  ; And when instdir is distinct, RunSetup after RunPrepInstDir succeeds with
  ; $BMInstIdValid = 1 intact.
  !insertmacro FreshRoots
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  StrCpy $BuildMedPF $PF
  StrCpy $BuildMedPD $PD
  StrCpy $BuildMedCleanState 1
  StrCpy $BuildMedAdmin $Me
  StrCpy $BuildMedTestSid $Me
  !ifdef ELEVATED
    StrCpy $BuildMedTestSid ""
  !endif
  Call BuildMedSetUpMachineFolders
  !insertmacro ExpectOk "setup after distinct instdir succeeds with ID check active" 0

!ifdef ELEVATED
  ; 12. Elevated: existing empty install dir owned by Users is refused.
  !insertmacro FreshRoots
  CreateDirectory "$PF\BuildMed Hub"
  Push "SeRestorePrivilege"
  Push 2
  Call BuildMedSetPrivilege
  Pop $R2
  System::Call 'advapi32::ConvertStringSidToSidW(w "S-1-5-32-545", *p .R3)i.R2'
  System::Call 'advapi32::SetNamedSecurityInfoW(w "$PF\BuildMed Hub", i 1, i 1, p R3, p 0, p 0, p 0)i.R2'
  System::Call 'kernel32::LocalFree(p R3)'
  Push "SeRestorePrivilege"
  Push 0
  Call BuildMedSetPrivilege
  Pop $R3
  !insertmacro RunPrepInstDir "$PF\BuildMed Hub"
  !insertmacro ExpectStop "instdir (elevated): owned by Users refused" "owned by S-1-5-32-545"
!endif

  RMDir /r $Fixtures
  FileWrite $Results "failures $Failures$\r$\n"
  FileClose $Results
  SetErrorLevel $Failures
SectionEnd
