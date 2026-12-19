; BuildMed: start the hub as the desktop user, never as administrator
; (ADR 0004, "The hub runs unelevated", #37).
;
; Setup and self-updates run elevated. The hub must not: products live in a
; Library users can write to, so an elevated hub would launch them with full
; rights. So setup starts the hub with the desktop shell's token, and if that
; fails it tells the player where to start the hub instead. It never falls
; back to starting it any other way.
;
; This is first-party, built from NSIS's own System plugin (zlib), the launch
; sequence ADR 0004 gives the uninstaller's cleanup. Tauri's
; `nsis_tauri_utils::RunAsUser` isn't used: in 0.6.1 it retries with
; ShellExecuteW, elevated, when CreateProcessWithTokenW fails with
; ERROR_ELEVATION_REQUIRED (for example, the player ticked "Run this program
; as an administrator" on the exe), and it treats a failed query of setup's
; own token as unelevated (council on PR #58).
;
; Needs LogicLib and FileFunc.

; $R0: the exe; $R1: its arguments. Out: $R2 = 1 if it started as the desktop
; user, 0 if it didn't. Fire and forget: the process and thread handles are
; closed at once.
;
; - Setup elevated, or its token can't be read (fail closed): enable
;   SeImpersonatePrivilege, take the token of the desktop shell's process
;   (GetShellWindow), duplicate it as a primary token, build that user's
;   environment, and start the exe with CreateProcessWithTokenW. Any failed
;   step is a failure; there's no other way in.
; - Setup unelevated (only the tests; per-machine setup always elevates):
;   CreateProcessW, which gives the child this unelevated token. Neither call
;   elevates, so an exe that requires administrator fails (740) here too.
Function BuildMedRunAsUser
  ; Saved and restored: $0-$9 and $R3-$R9. $R2 is the result.
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  Push $7
  Push $8
  Push $9
  Push $R3
  Push $R4
  Push $R5
  Push $R6
  Push $R7
  Push $R8
  Push $R9
  StrCpy $R2 0
  StrCpy $1 0 ; setup's token
  StrCpy $4 0 ; TOKEN_PRIVILEGES: SeImpersonatePrivilege enabled
  StrCpy $R4 0 ; TOKEN_PRIVILEGES: its previous state, to put back
  StrCpy $6 0 ; the shell's process
  StrCpy $7 0 ; the shell's token
  StrCpy $8 0 ; the hub's primary token
  StrCpy $R5 0 ; the user's environment block
  ; The command line, and the hub's folder as its working directory.
  StrCpy $9 '"$R0"'
  ${If} $R1 != ""
    StrCpy $9 '$9 $R1'
  ${EndIf}
  ${GetParent} "$R0" $5
  ; STARTUPINFOW (&l4: its own size) and PROCESS_INFORMATION, zeroed.
  System::Call '*(&l4, p, p, p, i, i, i, i, i, i, i, i, &i2, &i2, p, p, p, p) p .r2'
  System::Call '*(p, p, i, i) p .r3'

  System::Call 'kernel32::GetCurrentProcess() p .r0'
  ; TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES
  System::Call 'advapi32::OpenProcessToken(p r0, i 0x28, *p .r1) i .r0'
  ${If} $0 = 0
    StrCpy $1 0
    Goto done
  ${EndIf}
  ; TokenElevation (20). A failed query counts as elevated: fail closed.
  System::Call 'advapi32::GetTokenInformation(p r1, i 20, *i .R3, i 4, *i .R6) i .r0'
  ${If} $0 = 0
    StrCpy $R3 1
  ${EndIf}

  ${If} $R3 = 0
    ; Unelevated (the tests only): the child inherits this unelevated token.
    System::Call 'kernel32::CreateProcessW(w R0, w r9, p 0, p 0, i 0, i 0, p 0, w r5, p r2, p r3) i .r0'
    ${If} $0 <> 0
      StrCpy $R2 1
    ${EndIf}
    Goto done
  ${EndIf}

  ; 1. Enable SeImpersonatePrivilege; ERROR_NOT_ALL_ASSIGNED (1300) means
  ;    setup doesn't hold it.
  System::Call 'advapi32::LookupPrivilegeValueW(p 0, w "SeImpersonatePrivilege", *l .R7) i .r0'
  ${If} $0 = 0
    Goto done
  ${EndIf}
  System::Call '*(i 1, l R7, i 2) p .r4'
  System::Call '*(i, l, i) p .R4'
  System::Call 'advapi32::AdjustTokenPrivileges(p r1, i 0, p r4, i 16, p R4, *i .R6) i .r0 ?e'
  Pop $R8
  ${If} $0 = 0
  ${OrIf} $R8 <> 0
    ; Nothing was changed, so there's nothing to put back.
    System::Free $R4
    StrCpy $R4 0
    Goto done
  ${EndIf}
  ; 2. The desktop shell's process. No shell (no Explorer): a failure.
  System::Call 'user32::GetShellWindow() p .r0'
  ${If} $0 P= 0
    Goto done
  ${EndIf}
  System::Call 'user32::GetWindowThreadProcessId(p r0, *i .R6) i .r0'
  ${If} $0 = 0
    Goto done
  ${EndIf}
  ; PROCESS_QUERY_LIMITED_INFORMATION
  System::Call 'kernel32::OpenProcess(i 0x1000, i 0, i R6) p .r6'
  ${If} $6 P= 0
    Goto done
  ${EndIf}
  ; 3. Its token, duplicated as a primary token. TOKEN_QUERY | TOKEN_DUPLICATE,
  ;    then TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY |
  ;    TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID; SecurityImpersonation,
  ;    TokenPrimary.
  System::Call 'advapi32::OpenProcessToken(p r6, i 0xA, *p .r7) i .r0'
  ${If} $0 = 0
    StrCpy $7 0
    Goto done
  ${EndIf}
  System::Call 'advapi32::DuplicateTokenEx(p r7, i 0x18B, p 0, i 2, i 1, *p .r8) i .r0'
  ${If} $0 = 0
    StrCpy $8 0
    Goto done
  ${EndIf}
  ; 4. That user's environment, not setup's.
  System::Call 'userenv::CreateEnvironmentBlock(*p .R5, p r8, i 0) i .r0'
  ${If} $0 = 0
    StrCpy $R5 0
    Goto done
  ${EndIf}
  ; 5. Start the hub: CREATE_UNICODE_ENVIRONMENT. No fallback if it fails,
  ;    including ERROR_ELEVATION_REQUIRED.
  System::Call 'advapi32::CreateProcessWithTokenW(p r8, i 0, w R0, w r9, i 0x400, p R5, w r5, p r2, p r3) i .r0'
  ${If} $0 <> 0
    StrCpy $R2 1
  ${EndIf}

  done:
  ${If} $R2 = 1
    System::Call '*$3(p .r0, p .R6)'
    System::Call 'kernel32::CloseHandle(p r0)'
    System::Call 'kernel32::CloseHandle(p R6)'
  ${EndIf}
  ${If} $R5 P<> 0
    System::Call 'userenv::DestroyEnvironmentBlock(p R5)'
  ${EndIf}
  ${If} $8 P<> 0
    System::Call 'kernel32::CloseHandle(p r8)'
  ${EndIf}
  ${If} $7 P<> 0
    System::Call 'kernel32::CloseHandle(p r7)'
  ${EndIf}
  ${If} $6 P<> 0
    System::Call 'kernel32::CloseHandle(p r6)'
  ${EndIf}
  ${If} $R4 P<> 0
    ; Put SeImpersonatePrivilege back as it was.
    System::Call 'advapi32::AdjustTokenPrivileges(p r1, i 0, p R4, i 0, p 0, p 0)'
    System::Free $R4
  ${EndIf}
  ${If} $4 P<> 0
    System::Free $4
  ${EndIf}
  ${If} $1 P<> 0
    System::Call 'kernel32::CloseHandle(p r1)'
  ${EndIf}
  System::Free $3
  System::Free $2
  Pop $R9
  Pop $R8
  Pop $R7
  Pop $R6
  Pop $R5
  Pop $R4
  Pop $R3
  Pop $9
  Pop $8
  Pop $7
  Pop $6
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; $R0: the exe. Out: $R3, what to tell the player when the hub couldn't be
; started for them. The Start menu shortcut is optional in setup, so the
; message also names the desktop shortcut and the exe, as the hub's own
; refusal does (src/elevation.rs).
Function BuildMedHubNotStartedMessage
  StrCpy $R3 "Setup couldn't start BuildMed Hub with your normal rights, and won't start it as administrator.$\r$\n$\r$\nStart BuildMed Hub from the Start menu, a desktop shortcut or $\"$R0$\"."
FunctionEnd

; Passive and silent setup (the updater's /P /UPDATE /R): $R0 the exe, $R1
; its arguments. On failure, a message box, because passive mode skips the
; finish page; silent setup shows nothing (/SD).
Function BuildMedRunHubOrSay
  Push $R2
  Push $R3
  Call BuildMedRunAsUser
  ${If} $R2 <> 1
    Call BuildMedHubNotStartedMessage
    MessageBox MB_OK|MB_ICONEXCLAMATION "$R3" /SD IDOK
  ${EndIf}
  Pop $R3
  Pop $R2
FunctionEnd

; The finish page's "Run BuildMed Hub". A macro, because MUI declares
; $mui.FinishPage.Text and $mui.FinishPage.Run only in MUI_PAGE_FINISH; insert
; it after that page. Push the exe, then call BuildMedFinishPageRunHub from
; MUI_FINISHPAGE_RUN_FUNCTION. On failure it puts the message on the finish
; page, unticks and hides "Run", and aborts the page's leave, so the player
; reads it there; the next Finish closes setup.
!macro BuildMedFinishPageRunFunctions
  Function BuildMedFinishPageRunHub
    Exch $R0
    Push $R1
    Push $R2
    Push $R3
    Push $0
    Push $1
    Push $2
    StrCpy $R1 ""
    Call BuildMedRunAsUser
    ${If} $R2 <> 1
      Call BuildMedHubNotStartedMessage
      SendMessage $mui.FinishPage.Run ${BM_SETCHECK} ${BST_UNCHECKED} 0
      EnableWindow $mui.FinishPage.Run 0
      ShowWindow $mui.FinishPage.Run ${SW_HIDE}
      ; The label is sized for MUI's short text; grow it to 195 x 120 dialog
      ; units, the size MUI gives it on a finish page with no checkbox.
      System::Call '*(i 0, i 0, i 195, i 120) p .r0'
      System::Call 'user32::MapDialogRect(p $mui.FinishPage, p r0)'
      System::Call '*$0(i, i, i .r1, i .r2)'
      System::Free $0
      ; SWP_NOMOVE | SWP_NOZORDER
      System::Call 'user32::SetWindowPos(p $mui.FinishPage.Text, p 0, i 0, i 0, i r1, i r2, i 6)'
      SendMessage $mui.FinishPage.Text ${WM_SETTEXT} 0 "STR:$R3"
      Pop $2
      Pop $1
      Pop $0
      Pop $R3
      Pop $R2
      Pop $R1
      Pop $R0
      Abort
    ${EndIf}
    Pop $2
    Pop $1
    Pop $0
    Pop $R3
    Pop $R2
    Pop $R1
    Pop $R0
  FunctionEnd
!macroend
