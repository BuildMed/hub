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
  StrCpy $Failures 0
  FileOpen $Results "$EXEDIR\machine-folders-results.txt" w
  Call TestMySid
  Pop $Me
  !ifdef ELEVATED
    ; Setup's real owner. Files an elevated administrator creates are owned
    ; by Administrators too.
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
  ; A protected folder setup must list still stops it, and says why.
  System::Call 'kernel32::CreateFileW(w "$PD\BuildMed\Hub\trust", i 0x80000000, i 0, p 0, i 3, i 0x02000000, p 0)p.R6'
  ${If} $R6 = -1
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  fixture: can't hold trust open$\r$\n"
  ${EndIf}
  !insertmacro RunSetup 1
  !insertmacro ExpectStop "trust held open with no sharing" "another program has it open"
  System::Call 'kernel32::CloseHandle(p R6)'

  RMDir /r $Fixtures
  FileWrite $Results "failures $Failures$\r$\n"
  FileClose $Results
  SetErrorLevel $Failures
SectionEnd
