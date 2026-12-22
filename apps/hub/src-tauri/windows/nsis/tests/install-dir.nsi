; Tests for install-dir.nsh. Runs without elevation; `run_tests.py` builds and
; runs it and reads `install-dir-results.txt`, written next to the exe.

Unicode true
RequestExecutionLevel user
SilentInstall silent
!ifndef OUTFILE
  !define OUTFILE "install-dir-tests.exe"
!endif
OutFile "${OUTFILE}"

!include "LogicLib.nsh"
!include "FileFunc.nsh"

!define PRODUCTNAME "BuildMed Hub"
!define MAINBINARYNAME "BuildMed Hub"
!include "..\install-dir.nsh"

; Test-only: 1 when $R8 and $R9 are the same code units (ordinal, with
; case). NSIS's == is linguistic and would hide a stray soft hyphen.
Function TestSame
  System::Call 'kernel32::CompareStringOrdinal(w R8, i -1, w R9, i -1, i 0) i .R7'
  ${If} $R7 = 2
    StrCpy $R7 1
  ${Else}
    StrCpy $R7 0
  ${EndIf}
FunctionEnd

Var Results
Var Failures
Var Fixtures
Var TestU2024
Var TestU205F
Var TestU204D
Var TestShy
!ifdef BUILDMED_TEST_ANY_FOLDER
Var TestSid

; Current user's SID string, for the access-denied fixture.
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
  StrCpy $0 ""
  System::Call 'advapi32::ConvertSidToStringSidW(p r3, *p .r0)i.r3'
  ${If} $3 <> 0
    System::Call 'kernel32::lstrcpynW(w .r3, p r0, i ${NSIS_MAX_STRLEN})'
    System::Call 'kernel32::LocalFree(p r0)'
    StrCpy $0 $3
  ${Else}
    StrCpy $0 ""
  ${EndIf}
  System::Free $2
  System::Call 'kernel32::CloseHandle(p r1)'
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Stack in: path, then protected SDDL on top. Out: 1 on success.
Function TestSetProtectedSddl
  Exch $0 ; SDDL
  Exch
  Exch $1 ; path
  Push $2
  Push $3
  StrCpy $2 0
  System::Call 'advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(w r0, i 1, *p .r2, p 0)i.r3'
  ${If} $3 <> 0
    System::Call 'advapi32::SetFileSecurityW(w r1, i 0x80000004, p r2)i.r0'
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

!macro SetFixtureDacl path sddl
  Push "${path}"
  Push "${sddl}"
  Call TestSetProtectedSddl
  Pop $0
  ${If} $0 <> 1
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  setting fixture DACL on ${path}$\r$\n"
  ${EndIf}
!macroend
!endif

; Folder checks: `ok` is 1 when the folder must be accepted, `expect` is the
; canonical folder expected back (only compared when accepted).
!macro CheckDir input ok expect
  StrCpy $R0 "${input}"
  Call BuildMedCheckInstallDir
  ${If} $R1 == ""
    StrCpy $R5 1
  ${Else}
    StrCpy $R5 0
  ${EndIf}
  ; LogicLib combines AndIf/OrIf left to right, so spell the cases out.
  StrCpy $R6 0
  ${If} ${ok} == 1
    StrCpy $R8 "$R0"
    StrCpy $R9 "${expect}"
    Call TestSame
    ${If} $R5 == 1
    ${AndIf} $R7 = 1
      StrCpy $R6 1
    ${EndIf}
  ${ElseIf} $R5 == 0
    StrCpy $R6 1
  ${EndIf}
  ${If} $R6 == 1
    FileWrite $Results "pass  check  ${input}  $R1$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  check  ${input}  accepted=$R5 folder=$R0 reason=$R1$\r$\n"
  ${EndIf}
!macroend

!macro RawDir cmdline present expect
  StrCpy $R0 '${cmdline}'
  Call BuildMedRawCmdLineDir
  StrCpy $R8 "$R0"
  StrCpy $R9 '${expect}'
  Call TestSame
  ${If} $R7 = 1
  ${AndIf} $R1 = ${present}
    FileWrite $Results `pass  rawdir ${cmdline}$\r$\n`
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results `FAIL  rawdir ${cmdline}  got=$R0 present=$R1 expected=${expect}$\r$\n`
  ${EndIf}
!macroend

!macro ProductFolder input expect
  StrCpy $R0 "${input}"
  Call BuildMedProductFolder
  StrCpy $R8 "$R0"
  StrCpy $R9 "${expect}"
  Call TestSame
  ${If} $R7 = 1
    FileWrite $Results "pass  folder ${input}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  folder ${input}  got=$R0 expected=${expect}$\r$\n"
  ${EndIf}
!macroend

!macro SamePath a b expect
  Push "${a}"
  Push "${b}"
  Call BuildMedSamePath
  Pop $R0
  ${If} $R0 = ${expect}
    FileWrite $Results "pass  same   ${a} | ${b}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  same   ${a} | ${b}  got=$R0 expected=${expect}$\r$\n"
  ${EndIf}
!macroend

!macro Overlaps a b expect
  Push "${a}"
  Push "${b}"
  Call BuildMedOverlaps
  Pop $R0
  ${If} $R0 = ${expect}
    FileWrite $Results "pass  overlap ${a} | ${b}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  overlap ${a} | ${b}  got=$R0 expected=${expect}$\r$\n"
  ${EndIf}
!macroend

!macro Canonical input expect
  StrCpy $R0 "${input}"
  Call BuildMedCanonicalPath
  StrCpy $R8 "$R0"
  StrCpy $R9 "${expect}"
  Call TestSame
  ${If} $R7 = 1
    FileWrite $Results "pass  canon  ${input}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  canon  ${input}  got=$R0 expected=${expect}$\r$\n"
  ${EndIf}
!macroend

Section
  StrCpy $Failures 0
  FileOpen $Results "$EXEDIR\install-dir-results.txt" w

  ; The raw /D= this exe was started with, read from the real command line
  ; (run_tests.py starts it with /D= and checks this line). NSIS has
  ; already removed /D= from $CMDLINE and cleaned $INSTDIR by now.
  ClearErrors
  Call BuildMedRawCommandLine
  Pop $R0
  ${If} ${Errors}
    FileWrite $Results `rawcmd TOOLONG instdir <$INSTDIR>$\r$\n`
  ${Else}
    Call BuildMedRawCmdLineDir
    FileWrite $Results `rawcmd <$R0> present=$R1 instdir <$INSTDIR> cmdline <$CMDLINE>$\r$\n`
  ${EndIf}

  ; Build look-alike Unicode code points at run time so they stay visible.
  IntFmt $TestShy "%c" 0x00AD   ; soft hyphen
  IntFmt $TestU2024 "%c" 0x2024 ; ONE DOT LEADER (linguistic == ".")
  IntFmt $TestU205F "%c" 0x205F ; MEDIUM MATHEMATICAL SPACE (linguistic == " ")
  IntFmt $TestU204D "%c" 0x204D ; BLACK RIGHTWARDS BULLET (linguistic quote check)

  ; Fixtures: an empty folder, a folder with other files, an existing install.
  GetTempFileName $Fixtures
  Delete $Fixtures
  CreateDirectory "$Fixtures\empty"
  CreateDirectory "$Fixtures\other"
  FileOpen $0 "$Fixtures\other\uninstall.exe" w
  FileClose $0
  CreateDirectory "$Fixtures\u2024dir"
  FileOpen $0 "$Fixtures\u2024dir\$TestU2024" w
  FileClose $0
  CreateDirectory "$Fixtures\shydir"
  FileOpen $0 "$Fixtures\shydir\$TestShy" w
  FileClose $0
  CreateDirectory "$Fixtures\hub\${PRODUCTNAME}"
  FileOpen $0 "$Fixtures\hub\${PRODUCTNAME}\${MAINBINARYNAME}.exe" w
  FileClose $0
  FileOpen $0 "$Fixtures\afile" w
  FileClose $0
  CreateDirectory "$Fixtures\fakehub\${MAINBINARYNAME}.exe"
  nsExec::Exec 'cmd.exe /c mklink /J "$Fixtures\junction" "$Fixtures\empty"'
  Pop $0
  ; An install whose uninstall.exe is a folder.
  CreateDirectory "$Fixtures\badhub\${PRODUCTNAME}\uninstall.exe"
  FileOpen $0 "$Fixtures\badhub\${PRODUCTNAME}\${MAINBINARYNAME}.exe" w
  FileClose $0
  CreateDirectory "$Fixtures\badnotices\${PRODUCTNAME}\THIRD-PARTY-NOTICES.txt"
  FileOpen $0 "$Fixtures\badnotices\${PRODUCTNAME}\${MAINBINARYNAME}.exe" w
  FileClose $0

  !insertmacro ProductFolder "D:\" "D:\${PRODUCTNAME}"
  !insertmacro ProductFolder "D:\Apps" "D:\Apps\${PRODUCTNAME}"
  !insertmacro ProductFolder "D:\Apps\\" "D:\Apps\${PRODUCTNAME}"
  !insertmacro ProductFolder "D:\Apps\${PRODUCTNAME}\" "D:\Apps\${PRODUCTNAME}"
  !insertmacro ProductFolder "D:\Apps\${PRODUCTNAME}\." "D:\Apps\${PRODUCTNAME}"
  !insertmacro ProductFolder "D:\Apps\x\.." "D:\Apps\${PRODUCTNAME}"

  ; Rules that apply in every build.
  !insertmacro CheckDir "$WINDIR\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$WINDIR" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64\..\Windows\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\" 0 ""
  !insertmacro CheckDir "C:\Program Files\..\" 0 ""
  !insertmacro CheckDir "\\server\share\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "\\?\C:\Windows\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "relative\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:relative" 0 ""
  !insertmacro CheckDir "C:\Program Files\CON/../${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\Program Files\Tab$\tName" 0 ""
  !insertmacro CheckDir "C:\Program Files\${PRODUCTNAME}$\r" 0 ""
  !insertmacro CheckDir "C:/Program Files/${PRODUCTNAME}" 0 ""
  !insertmacro Canonical "C:\Program Files\.\${PRODUCTNAME}\" "C:\Program Files\${PRODUCTNAME}"
  !insertmacro Canonical "C:\Program Files\x\..\${PRODUCTNAME}" "C:\Program Files\${PRODUCTNAME}"
  !insertmacro CheckDir "?:\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "1:\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "c:\program files\${PRODUCTNAME}" 1 "c:\program files\${PRODUCTNAME}"
  !insertmacro CheckDir "" 0 ""
  !insertmacro CheckDir "C:\Program Files\Bad|Name" 0 ""
  !insertmacro CheckDir "C:\Program Files\Bad?Name" 0 ""
  !insertmacro CheckDir "C:\Program Files\a:b" 0 ""
  !insertmacro CheckDir "C:\Program Files\CON" 0 ""
  !insertmacro CheckDir "C:\Program Files\com1.txt\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\Program Files\Lpt9" 0 ""
  !insertmacro CheckDir "C:\Program Files\CONIN$$" 0 ""
  !insertmacro CheckDir "C:\Program Files\conout$$.log" 0 ""
  !insertmacro CheckDir "C:\Program Files\COM¹" 0 ""
  !insertmacro CheckDir "C:\Program Files\LPT³\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\Program Files\name. \${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\Program Files\Foo.\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\Program Files\Foo \${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\Program Files\Foo­." 0 ""
  !insertmacro CheckDir "C:\Program Files\$TestShy." 0 ""
  !insertmacro CheckDir "C:\Program Files\$TestU2024." 0 ""
  !insertmacro CheckDir "C:\Program Files\$TestShy..\x" 0 ""
  ; Look-alike characters that Windows does NOT reserve must not be wrongly refused.
  !insertmacro CheckDir "$PROGRAMFILES64\Foo$TestU2024" 1 "$PROGRAMFILES64\Foo$TestU2024"
  !insertmacro CheckDir "$PROGRAMFILES64\Foo$TestU205F" 1 "$PROGRAMFILES64\Foo$TestU205F"
  !insertmacro CheckDir "$PROGRAMFILES64\C$TestShyON" 1 "$PROGRAMFILES64\C$TestShyON"
  !insertmacro CheckDir "$PROGRAMFILES64\CON$TestU2024" 1 "$PROGRAMFILES64\CON$TestU2024"
  !insertmacro CheckDir "C:\Program Files\aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\${PRODUCTNAME}" 0 ""

  ; The raw /D= value, before NSIS strips anything.
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /D=C:\Program Files\Bad?Name' 1 'C:\Program Files\Bad?Name'
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /D=C:\Program Files\Foo. ' 1 'C:\Program Files\Foo.'
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /D=C:\Program Files\BuildMed Hub' 1 'C:\Program Files\BuildMed Hub'
  !insertmacro RawDir '"C:\Temp\setup.exe" /S' 0 ''
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /d=C:\x' 0 ''
  !insertmacro RawDir '"C:\Temp\setup.exe" /D=C:\a /D=C:\b' 1 'C:\a /D=C:\b'
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /R /ARGS "test /D=example" /D=C:\Program Files\Custom' 1 'C:\Program Files\Custom'
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /ARGS "a /D=b"' 0 ''
  !insertmacro RawDir '"C:\Temp\setup.exe" /S "x /D=y"' 0 ''
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /UPDATE /ARGS "buildmed://open x /D=y"' 0 ''
  !insertmacro RawDir '"C:\Temp\set /D=up.exe" /S' 0 ''
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /D=' 1 ''
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /R /ARGS "foo \" hi" /D=C:\Program Files\Foo?Bar' 1 'C:\Program Files\Foo?Bar'
  !insertmacro RawDir '"C:\Temp\setup.exe" /S /R /ARGS "foo \" hi" /D=' 1 ''
  !insertmacro RawDir 'C:\Temp\setup.exe /S /D=C:\x' 1 'C:\x'
  !insertmacro RawDir '"C:\Temp\setup.exe" /SD=C:\x' 0 ''
  ; /D= counts only directly after an ordinary ASCII space (0x20), matching NSIS.
  !insertmacro RawDir '"C:\Temp\setup.exe" "foo"/D=C:\x' 0 ''
  !insertmacro RawDir '"C:\Temp\setup.exe"/D=C:\x' 0 ''
  !insertmacro RawDir '"C:\Temp\setup.exe" "foo"bar /D=C:\x' 1 'C:\x'
  !insertmacro RawDir 'C:\Temp\setup.exe$TestU205F/D=C:\x' 0 ''
  !insertmacro RawDir 'C:\Temp\setup.exe /D=C:\x$TestU205F' 1 'C:\x$TestU205F'
  !insertmacro RawDir 'C:\Temp\setup.exe $TestU204Da /D=C:\x$TestU204D' 1 'C:\x$TestU204D'

  ; The default Library's tree is refused in every build.
  !insertmacro CheckDir "$PROGRAMFILES64\BuildMed" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64\buildmed\" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64\BuildMed\Library\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64\BuildMed\${PRODUCTNAME}" 0 ""
  !insertmacro Overlaps "C:\Program Files\BuildMed" "C:\Program Files\BuildMed" 1
  !insertmacro Overlaps "C:\Program Files\BuildMed\Library" "c:\program files\buildmed" 1
  !insertmacro Overlaps "C:\Program Files" "C:\Program Files\BuildMed" 1
  !insertmacro Overlaps "C:\Program Files\BuildMed Hub" "C:\Program Files\BuildMed" 0
  !insertmacro Overlaps "C:\Program Files\BuildMe" "C:\Program Files\BuildMed" 0
  !insertmacro Overlaps "C:\Program Files\BuildMed­\x" "C:\Program Files\BuildMed" 0

  ; Paths compared as Windows compares names: ordinal, ignoring case.
  !insertmacro SamePath "C:\Program Files" "c:\program files" 1
  !insertmacro SamePath "C:\Program­ Files" "C:\Program Files" 0
  !insertmacro SamePath "C:\Program Files\Café" "C:\Program Files\Café" 0

!ifndef BUILDMED_TEST_ANY_FOLDER
  ; The installer's build: only folders inside Program Files.
  !insertmacro CheckDir "C:\WINDOWS­\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64\${PRODUCTNAME}" 1 "$PROGRAMFILES64\${PRODUCTNAME}"
  !insertmacro CheckDir "$PROGRAMFILES64\${PRODUCTNAME}\\" 1 "$PROGRAMFILES64\${PRODUCTNAME}"
  !insertmacro CheckDir "$PROGRAMFILES64\BuildMed\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES32\Steam\${PRODUCTNAME}" 0 ""
  ; Look-alikes of Program Files, which any user may create at the root.
  !insertmacro CheckDir "C:\Program Files­Example" 0 ""
  !insertmacro CheckDir "C:\Program Files﻿Example" 0 ""
  !insertmacro CheckDir "C:\Program Files­\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\Program Files­Foo" 0 ""
  !insertmacro CheckDir "C:\Program Files­⧵${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "C:\Program­ Files\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64\${PRODUCTNAME}\." 1 "$PROGRAMFILES64\${PRODUCTNAME}"
  !insertmacro CheckDir "$PROGRAMFILES32\${PRODUCTNAME}" 1 "$PROGRAMFILES32\${PRODUCTNAME}"
  !insertmacro CheckDir "$PROGRAMFILES64\Console Hub" 1 "$PROGRAMFILES64\Console Hub"
  !insertmacro CheckDir "$PROGRAMFILES64\COM10" 1 "$PROGRAMFILES64\COM10"
  !insertmacro CheckDir "$PROGRAMFILES64" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64 Extra\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$Fixtures\empty" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64\..\Apps\${PRODUCTNAME}" 0 ""
!else
  ; The test build, without the Program Files rule: empty, new, existing.
  !insertmacro CheckDir "$Fixtures\empty" 1 "$Fixtures\empty"
  !insertmacro CheckDir "$Fixtures\new\${PRODUCTNAME}" 1 "$Fixtures\new\${PRODUCTNAME}"
  !insertmacro CheckDir "$Fixtures\hub\${PRODUCTNAME}" 1 "$Fixtures\hub\${PRODUCTNAME}"
  !insertmacro CheckDir "$Fixtures\empty\..\empty" 1 "$Fixtures\empty"
  !insertmacro CheckDir "$Fixtures\other" 0 ""
    CreateDirectory "$Fixtures\staged\.hub-setup-123"
    !insertmacro CheckDir "$Fixtures\staged" 1 "$Fixtures\staged"
    CreateDirectory "$Fixtures\staged\.hub-setup-123other"
    !insertmacro CheckDir "$Fixtures\staged" 0 ""
  !insertmacro CheckDir "$Fixtures\u2024dir" 0 ""
  !insertmacro CheckDir "$Fixtures\shydir" 0 ""
  !insertmacro CheckDir "$Fixtures\afile" 0 ""
  !insertmacro CheckDir "$Fixtures\afile\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$Fixtures\fakehub" 0 ""
  !insertmacro CheckDir "$Fixtures\junction" 0 ""
  !insertmacro CheckDir "$Fixtures\junction\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$Fixtures\badhub\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$Fixtures\badnotices\${PRODUCTNAME}" 0 ""
  !insertmacro CheckDir "$PROGRAMFILES64\BuildMedX\${PRODUCTNAME}" 1 "$PROGRAMFILES64\BuildMedX\${PRODUCTNAME}"
  ; A look-alike of $WINDIR is not inside $WINDIR under ordinal comparison.
  !insertmacro CheckDir "C:\WINDOWS$TestShy\${PRODUCTNAME}" 1 "C:\WINDOWS$TestShy\${PRODUCTNAME}"

  ; Last test: drop privileges in this test process only. In particular,
  ; SeChangeNotifyPrivilege normally bypasses FILE_TRAVERSE checks. Deny
  ; traversal and listing on the parent and reading attributes on the child.
  Call TestMySid
  Pop $TestSid
  CreateDirectory "$Fixtures\denied_parent\denied_child"
  !insertmacro SetFixtureDacl "$Fixtures\denied_parent\denied_child" "D:P(D;;0x80;;;$TestSid)(A;;FA;;;$TestSid)"
  !insertmacro SetFixtureDacl "$Fixtures\denied_parent" "D:P(D;;0x21;;;$TestSid)(A;;FA;;;$TestSid)"
  System::Call 'advapi32::OpenProcessToken(p -1, i 0x20, *p .r1)i.r0'
  ${If} $0 <> 0
    System::Call 'advapi32::AdjustTokenPrivileges(p r1, i 1, p 0, i 0, p 0, p 0)i.r0'
    System::Call 'kernel32::CloseHandle(p r1)'
  ${EndIf}
  ${If} $0 = 0
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  disabling test process privileges$\r$\n"
  ${EndIf}
  StrCpy $R0 "$Fixtures\denied_parent\denied_child"
  Call BuildMedCheckInstallDir
  System::Call 'kernel32::FindStringOrdinal(i 0, w R1, i -1, w "denied_child (error 5)", i -1, i 0) i .R2'
  ${If} $R1 != ""
  ${AndIf} $R2 >= 0
    FileWrite $Results "pass  check  access-denied fixture  [$R1]$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  check  access-denied fixture  reason=<$R1>$\r$\n"
  ${EndIf}
  ; Restore the parent first so we can reach the child again.
  !insertmacro SetFixtureDacl "$Fixtures\denied_parent" "D:P(A;OICI;FA;;;$TestSid)"
  !insertmacro SetFixtureDacl "$Fixtures\denied_parent\denied_child" "D:P(A;OICI;FA;;;$TestSid)"
!endif

  RMDir "$Fixtures\junction" ; the link only, never its target

  RMDir /r $Fixtures
  FileWrite $Results "failures $Failures$\r$\n"
  FileClose $Results
  SetErrorLevel $Failures
SectionEnd
