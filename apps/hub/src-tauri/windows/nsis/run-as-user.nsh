; BuildMed: start the hub as the desktop user, never as administrator
; (ADR 0004, "The hub runs unelevated", #37).
;
; Setup and self-updates run elevated. The hub must not: products live in a
; Library users can write to, so an elevated hub would launch them with full
; rights. `nsis_tauri_utils::RunAsUser` (Tauri's own plugin, MIT or
; Apache-2.0, already in every Tauri installer) starts the hub with the
; desktop shell's token, fire and forget. It pushes 0 when the process
; started and 1 when it didn't; the installer used to ignore that. Now a
; failure tells the player where to start the hub instead, and setup never
; falls back to starting it elevated.
;
; Needs LogicLib, and the plugin directory added before this file is included.

!define BUILDMED_RUNASUSER_NOTHING "BuildMedRunAsUser:nothing-pushed"

; $R0: the exe; $R1: its arguments. Out: $R2 = 1 if it started as the desktop
; user, 0 if it didn't. Anything but the plugin's "0" counts as a failure,
; including a plugin that pushed nothing at all.
Function BuildMedRunAsUser
  Push $0
  Push $1
  Push "${BUILDMED_RUNASUSER_NOTHING}"
  nsis_tauri_utils::RunAsUser "$R0" "$R1"
  Pop $0
  StrCpy $R2 0
  ${If} $0 != "${BUILDMED_RUNASUSER_NOTHING}"
    Pop $1 ; the marker, still under the plugin's result
    ${If} $0 == "0"
      StrCpy $R2 1
    ${EndIf}
  ${EndIf}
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
    MessageBox MB_OK|MB_ICONINFORMATION "$R3" /SD IDOK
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
