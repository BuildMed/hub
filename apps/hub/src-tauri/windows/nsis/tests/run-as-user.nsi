; Tests for run-as-user.nsh (#37). `run_tests.py` builds and runs it and
; reads `run-as-user-results.txt`, written next to the exe.
;
; The exe starts itself as the "hub" with /probe=<file>; the probe writes its
; own token's TokenIsElevated and TokenElevationType, and its arguments.
; Unelevated, BuildMedRunAsUser starts it with CreateProcessW. Built with
; -DELEVATED (`run_tests.py --elevated`, from an elevated prompt), it runs
; setup's own path: the desktop shell's token and CreateProcessWithTokenW,
; and the probe must come back unelevated. Built with -DADMIN_PROBE, it's a
; probe that requires administrator: starting it must fail, never elevate. What only a standard account can show is in the README's
; "Testing".

Unicode true
; "user" is asInvoker: elevated only when started from an elevated prompt.
!ifdef ADMIN_PROBE
  RequestExecutionLevel admin
!else
  RequestExecutionLevel user
!endif
SilentInstall silent
!ifndef OUTFILE
  !define OUTFILE "run-as-user-tests.exe"
!endif
OutFile "${OUTFILE}"
!ifndef ADMIN_PROBE
  !ifndef ADMIN_PROBE_EXE
    !error "run_tests.py passes ADMIN_PROBE_EXE, this file built with -DADMIN_PROBE"
  !endif
!endif

!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "WinMessages.nsh"

!include "..\run-as-user.nsh"

Var Results
Var Failures

!macro Check COND LABEL DETAIL
  ${If} ${COND}
    FileWrite $Results "pass  ${LABEL}$\r$\n"
  ${Else}
    IntOp $Failures $Failures + 1
    FileWrite $Results "FAIL  ${LABEL}  [${DETAIL}]$\r$\n"
  ${EndIf}
!macroend

; Stack in: haystack, then needle on top. Out: $R9 = 1 if the haystack
; contains the needle, else 0.
Function Contains
  Exch $1 ; needle
  Exch
  Exch $0 ; haystack
  Push $2
  Push $3
  Push $4
  StrLen $2 $1
  StrLen $4 $0
  StrCpy $R9 0
  StrCpy $3 0
  ${DoWhile} $3 <= $4
    Push $5
    StrCpy $5 $0 $2 $3
    ${If} $5 == $1
      StrCpy $R9 1
    ${EndIf}
    Pop $5
    ${IfThen} $R9 = 1 ${|} ${Break} ${|}
    IntOp $3 $3 + 1
  ${Loop}
  Pop $4
  Pop $3
  Pop $2
  Pop $0
  Pop $1
FunctionEnd

!macro CheckContains HAYSTACK NEEDLE LABEL
  Push `${HAYSTACK}`
  Push `${NEEDLE}`
  Call Contains
  !insertmacro Check "$R9 == 1" "${LABEL}" "${HAYSTACK}"
!macroend

; Out: $R5 = TokenIsElevated, $R6 = TokenElevationType of this process, or
; "?" when the query fails.
Function TokenElevation
  Push $0
  System::Call 'kernel32::GetCurrentProcess()p.r0'
  Push $0
  Call ProcessTokenElevation
  Pop $0
FunctionEnd

; The same for the desktop shell's process (GetShellWindow), the token setup
; starts the hub with when it is elevated. "none" when there is no shell.
Function ShellTokenElevation
  Push $0
  Push $1
  StrCpy $R5 "none"
  StrCpy $R6 "none"
  System::Call 'user32::GetShellWindow()p.r0'
  ${If} $0 P<> 0
    System::Call 'user32::GetWindowThreadProcessId(p r0, *i .r1)i.r0'
    ; PROCESS_QUERY_LIMITED_INFORMATION
    System::Call 'kernel32::OpenProcess(i 0x1000, i 0, i r1)p.r0'
    StrCpy $R5 "?"
    StrCpy $R6 "?"
    ${If} $0 P<> 0
      Push $0
      Call ProcessTokenElevation
      System::Call 'kernel32::CloseHandle(p r0)'
    ${EndIf}
  ${EndIf}
  Pop $1
  Pop $0
FunctionEnd

; Stack in: a process handle. Out: $R5, $R6 as above.
Function ProcessTokenElevation
  Exch $0
  Push $1
  Push $2
  StrCpy $R5 "?"
  StrCpy $R6 "?"
  ; TOKEN_QUERY
  System::Call 'advapi32::OpenProcessToken(p r0, i 8, *p .r1)i.r2'
  ${If} $2 <> 0
    ; TokenElevation (20), then TokenElevationType (18)
    System::Call 'advapi32::GetTokenInformation(p r1, i 20, *i .R5, i 4, *i .r2)i.r0'
    ${IfThen} $0 = 0 ${|} StrCpy $R5 "?" ${|}
    System::Call 'advapi32::GetTokenInformation(p r1, i 18, *i .R6, i 4, *i .r2)i.r0'
    ${IfThen} $0 = 0 ${|} StrCpy $R6 "?" ${|}
    System::Call 'kernel32::CloseHandle(p r1)'
  ${EndIf}
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; The probe: writes "elevated=<n> type=<t> args=<parameters>" to its file,
; through a temporary file renamed into place, so the test never reads half.
Function Probe
  ${GetParameters} $R1
  ${GetOptions} $R1 "/probe=" $R0
  Call TokenElevation
  FileOpen $0 "$R0.tmp" w
  FileWrite $0 "elevated=$R5 type=$R6 args=$R1"
  FileClose $0
  Rename "$R0.tmp" "$R0"
FunctionEnd

; $R0: a file. Waits up to 15 s for it. Out: $R4, its first line, or "".
Function WaitForFile
  StrCpy $R4 ""
  StrCpy $1 0
  ${Do}
    ${If} ${FileExists} "$R0"
      FileOpen $0 "$R0" r
      FileRead $0 $R4
      FileClose $0
      ${Break}
    ${EndIf}
    Sleep 100
    IntOp $1 $1 + 1
  ${LoopUntil} $1 >= 150
FunctionEnd

Section
  ${GetParameters} $R1
  ClearErrors
  ${GetOptions} $R1 "/probe=" $R0
  ${IfNot} ${Errors}
    Call Probe
    Return
  ${EndIf}

  FileOpen $Results "$EXEDIR\run-as-user-results.txt" w
  StrCpy $Failures 0
  Call TokenElevation
  FileWrite $Results "runner: TokenIsElevated $R5, TokenElevationType $R6$\r$\n"
  !ifdef ELEVATED
    !insertmacro Check "$R5 == 1" "the runner is elevated (run from an elevated prompt)" "TokenIsElevated $R5"
  !else
    !insertmacro Check "$R5 == 0" "the runner is unelevated" "TokenIsElevated $R5"
  !endif

  ; A canary under every call: each must leave the stack as it found it.
  Push "canary"

  ; What the hub's token must be. Unelevated, setup's own (inherited).
  ; Elevated, the desktop shell's: unelevated on a normal PC; elevated where
  ; UAC is off, as on CI's runners, where the hub then warns (ADR 0004's
  ; 1/Default row); "none" when there is no shell, and then the start must
  ; be reported as failed.
  !ifdef ELEVATED
    Call ShellTokenElevation
  !else
    Call TokenElevation
  !endif
  StrCpy $R7 "elevated=$R5 type=$R6 "
  StrCpy $R8 $R5
  FileWrite $Results "expected hub token: $R7$\r$\n"

  ; 1. The "hub" starts with that token, and with its arguments.
  StrCpy $R0 "$EXEPATH"
  ; /probe= last: GetOptions reads its value up to the next option.
  StrCpy $R1 '--from-update /probe="$EXEDIR\probe.txt"'
  Delete "$EXEDIR\probe.txt"
  Call BuildMedRunAsUser
  ${If} $R8 == "none"
    !insertmacro Check "$R2 == 0" "with no desktop shell, the start is reported as failed" "R2 $R2"
  ${Else}
    !insertmacro Check "$R2 == 1" "BuildMedRunAsUser reports that the hub started" "R2 $R2"
    StrCpy $R0 "$EXEDIR\probe.txt"
    Call WaitForFile
    FileWrite $Results "probe: $R4$\r$\n"
    StrLen $0 $R7
    StrCpy $0 $R4 $0
    !insertmacro Check "$0 == $R7" "the hub runs with the expected token" "$R4"
    !insertmacro CheckContains "$R4" "--from-update" "the hub gets its arguments"
    ${If} $R8 == 0
      !insertmacro CheckContains "$R4" "elevated=0 " "the hub runs unelevated"
    ${Else}
      FileWrite $Results "note  UAC is off here: the shell, and so the hub, is elevated (ADR 0004's 1/Default row)$\r$\n"
    ${EndIf}
  ${EndIf}

  ; 2. A hub that can't start is reported, not assumed.
  StrCpy $R0 "$EXEDIR\missing\BuildMed Hub.exe"
  StrCpy $R1 ""
  Call BuildMedRunAsUser
  !insertmacro Check "$R2 == 0" "a hub that doesn't start is reported" "R2 $R2"

  ; 3. A hub that requires administrator (as with "Run this program as an
  ; administrator" ticked on the exe) fails with ERROR_ELEVATION_REQUIRED and
  ; is reported, never started elevated: Tauri's plugin fell back to
  ; ShellExecuteW here.
  !ifndef ADMIN_PROBE
  ${If} $R8 == 1
    FileWrite $Results "skip  a hub that requires administrator: UAC is off here, so it may start$\r$\n"
  ${Else}
    StrCpy $R0 "${ADMIN_PROBE_EXE}"
    StrCpy $R1 '/probe="$EXEDIR\admin-probe.txt"'
    Delete "$EXEDIR\admin-probe.txt"
    Call BuildMedRunAsUser
    !insertmacro Check "$R2 == 0" "a hub that requires administrator is reported, not elevated" "R2 $R2"
    Sleep 3000
    ${If} ${FileExists} "$EXEDIR\admin-probe.txt"
      StrCpy $0 1
    ${Else}
      StrCpy $0 0
    ${EndIf}
    !insertmacro Check "$0 == 0" "nothing started it anyway" "admin-probe.txt exists"
  ${EndIf}
  !endif

  ; 4. The message names the Start menu and the exe.
  StrCpy $R0 "C:\Program Files\BuildMed Hub\BuildMed Hub.exe"
  Call BuildMedHubNotStartedMessage
  !insertmacro CheckContains "$R3" "Start menu" "the message names the Start menu"
  !insertmacro CheckContains "$R3" '"C:\Program Files\BuildMed Hub\BuildMed Hub.exe"' "the message names the exe"
  !insertmacro CheckContains "$R3" "won't start it as administrator" "the message says setup won't elevate it"

  ; 5. Passive and silent setup: a failure doesn't stop setup (the message
  ; box is skipped in silent mode) and leaves the registers alone.
  StrCpy $R0 "$EXEDIR\missing\BuildMed Hub.exe"
  StrCpy $R1 "--x"
  StrCpy $R2 "keep2"
  StrCpy $R3 "keep3"
  Call BuildMedRunHubOrSay
  !insertmacro Check "$R2$R3 == keep2keep3" "BuildMedRunHubOrSay keeps R2 and R3" "$R2 $R3"

  Pop $0
  !insertmacro Check "$0 == canary" "the stack is balanced" "$0"

  FileWrite $Results "failures: $Failures$\r$\n"
  FileClose $Results
  SetErrorLevel $Failures
SectionEnd
