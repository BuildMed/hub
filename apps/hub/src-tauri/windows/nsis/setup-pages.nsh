; BuildMed Hub: the one-page setup and its "Advanced options" page (ADR 0004).
;
; First-party, included by `installer.nsi` in place of MUI_PAGE_DIRECTORY.
; The setup page has one big Install button (the wizard's Next button,
; relabelled). "Advanced options" opens a second page with the install folder
; and the shortcut choices. Both pages are skipped in passive and silent mode.

!define BUILDMED_BG 0x07111F
!define BUILDMED_PANEL 0x0C1C33
!define BUILDMED_TEXT 0xE8F1FB
!define BUILDMED_MUTED 0x8EA4C2
!define BUILDMED_ACCENT 0x2AD4F0

; Window handles and fonts
Var SetupDialog
Var SetupBanner
Var SetupBannerImage
Var SetupTitle
Var SetupBody
Var SetupLocation
Var SetupAdvancedLink
Var AdvancedDialog
Var AdvancedFolder
Var AdvancedBrowse
Var AdvancedDesktop
Var AdvancedStartMenu
Var BuildMedTitleFont
Var BuildMedBoldFont

; Recolours one control: text colour and background.
!macro BuildMedColours hwnd text bg
  SetCtlColors ${hwnd} ${text} ${bg}
!macroend

; Classic (unthemed) checkboxes, so that SetCtlColors can recolour their text.
!macro BuildMedUnthemed hwnd
  System::Call 'uxtheme::SetWindowTheme(p ${hwnd}, w " ", w " ")'
!macroend

Function BuildMedFonts
  ${If} $BuildMedTitleFont == ""
    CreateFont $BuildMedTitleFont "Segoe UI" 16 700
    CreateFont $BuildMedBoldFont "Segoe UI" 9 700
  ${EndIf}
FunctionEnd

; Shows or hides the wizard's Back button. The setup page is the first page a
; new install sees, so Back would do nothing there.
!macro BuildMedBackButton show
  GetDlgItem $0 $HWNDPARENT 3
  ShowWindow $0 ${show}
!macroend

; Relabels the wizard's Next button as "Install".
Function BuildMedInstallButton
  GetDlgItem $0 $HWNDPARENT 1
  SendMessage $0 ${WM_SETTEXT} 0 "STR:Install"
FunctionEnd

; ---------------------------------------------------------------------------
; The one-page setup

Function SetupPageShow
  ${IfThen} $PassiveMode = 1 ${|} Abort ${|}
  StrCpy $ShowAdvancedOptions 0
  Call BuildMedFonts

  !insertmacro MUI_HEADER_TEXT "Install ${PRODUCTNAME}" "Installs for everyone on this PC."

  nsDialogs::Create 1018
  Pop $SetupDialog
  ${If} $SetupDialog == error
    Abort
  ${EndIf}
  ${IfThen} $(^RTL) = 1 ${|} nsDialogs::SetRTL $(^RTL) ${|}
  !insertmacro BuildMedColours $SetupDialog ${BUILDMED_TEXT} ${BUILDMED_BG}

  ${NSD_CreateBitmap} 0 0 100% 64u ""
  Pop $SetupBanner
  InitPluginsDir
  File "/oname=$PLUGINSDIR\setup-banner.bmp" "${TAURIDIR}\windows\nsis\setup-banner.bmp"
  ${NSD_SetStretchedImage} $SetupBanner "$PLUGINSDIR\setup-banner.bmp" $SetupBannerImage

  ${NSD_CreateLabel} 8u 70u -16u 16u "${PRODUCTNAME}"
  Pop $SetupTitle
  SendMessage $SetupTitle ${WM_SETFONT} $BuildMedTitleFont 1
  !insertmacro BuildMedColours $SetupTitle ${BUILDMED_TEXT} ${BUILDMED_BG}

  ${NSD_CreateLabel} 8u 86u -16u 18u "Installs, updates and launches BuildMed products, starting with MedSim."
  Pop $SetupBody
  !insertmacro BuildMedColours $SetupBody ${BUILDMED_MUTED} ${BUILDMED_BG}

  ; Two lines, so that a long folder (a reinstall or `/D=`) wraps instead of clipping.
  ${NSD_CreateLabel} 8u 104u -16u 18u "Install to: $INSTDIR"
  Pop $SetupLocation
  !insertmacro BuildMedColours $SetupLocation ${BUILDMED_MUTED} ${BUILDMED_BG}

  ${NSD_CreateLink} 8u 124u 90u 10u "Advanced options"
  Pop $SetupAdvancedLink
  SendMessage $SetupAdvancedLink ${WM_SETFONT} $BuildMedBoldFont 1
  !insertmacro BuildMedColours $SetupAdvancedLink ${BUILDMED_ACCENT} ${BUILDMED_BG}
  ${NSD_OnClick} $SetupAdvancedLink SetupPageOpenAdvanced

  Call BuildMedInstallButton
  ; Back only leads somewhere when the reinstall page came first and the
  ; previous install is still there (not when the player chose to uninstall it).
  ReadRegStr $0 SHCTX "${UNINSTKEY}" "UninstallString"
  ${If} $0 == ""
    !insertmacro BuildMedBackButton ${SW_HIDE}
  ${Else}
    !insertmacro BuildMedBackButton ${SW_SHOW}
  ${EndIf}
  GetDlgItem $0 $HWNDPARENT 1
  ${NSD_SetFocus} $0
  nsDialogs::Show
  ${NSD_FreeImage} $SetupBannerImage
FunctionEnd

; "Advanced options": leave this page forwards, to the advanced page.
Function SetupPageOpenAdvanced
  Pop $0 ; nsDialogs pushes the clicked control's handle
  StrCpy $ShowAdvancedOptions 1
  SendMessage $HWNDPARENT 0x408 1 0 ; WM_NOTIFY_OUTER_NEXT: go to the next page
FunctionEnd

Function SetupPageLeave
FunctionEnd

; ---------------------------------------------------------------------------
; "Advanced options": install folder and shortcuts

Function AdvancedPageShow
  ${IfThen} $PassiveMode = 1 ${|} Abort ${|}
  ${IfThen} $ShowAdvancedOptions <> 1 ${|} Abort ${|}
  Call BuildMedFonts

  !insertmacro MUI_HEADER_TEXT "Advanced options" "Choose where to install ${PRODUCTNAME} and which shortcuts to create."

  nsDialogs::Create 1018
  Pop $AdvancedDialog
  ${If} $AdvancedDialog == error
    Abort
  ${EndIf}
  ${IfThen} $(^RTL) = 1 ${|} nsDialogs::SetRTL $(^RTL) ${|}
  !insertmacro BuildMedColours $AdvancedDialog ${BUILDMED_TEXT} ${BUILDMED_BG}

  ${NSD_CreateLabel} 8u 6u -16u 10u "Install folder"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $BuildMedBoldFont 1
  !insertmacro BuildMedColours $0 ${BUILDMED_TEXT} ${BUILDMED_BG}

  ${NSD_CreateDirRequest} 8u 19u -76u 13u "$INSTDIR"
  Pop $AdvancedFolder
  !insertmacro BuildMedColours $AdvancedFolder ${BUILDMED_TEXT} ${BUILDMED_PANEL}

  ${NSD_CreateBrowseButton} -64u 18u 56u 15u "Browse..."
  Pop $AdvancedBrowse
  ${NSD_OnClick} $AdvancedBrowse AdvancedPageBrowse

  ; While a previous install is there, its folder is fixed.
  ReadRegStr $0 SHCTX "${UNINSTKEY}" "UninstallString"
  ${If} $0 != ""
    EnableWindow $AdvancedFolder 0
    EnableWindow $AdvancedBrowse 0
  ${EndIf}

  ${NSD_CreateLabel} 8u 37u -16u 18u "For now the hub installs only in a folder of its own directly inside Program Files, which only administrators can change. Each player's settings stay in their own profile."
  Pop $0
  !insertmacro BuildMedColours $0 ${BUILDMED_MUTED} ${BUILDMED_BG}

  ${NSD_CreateLabel} 8u 64u -16u 10u "Shortcuts"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $BuildMedBoldFont 1
  !insertmacro BuildMedColours $0 ${BUILDMED_TEXT} ${BUILDMED_BG}

  ${NSD_CreateCheckbox} 8u 77u -16u 12u "Create a desktop shortcut"
  Pop $AdvancedDesktop
  !insertmacro BuildMedUnthemed $AdvancedDesktop
  !insertmacro BuildMedColours $AdvancedDesktop ${BUILDMED_TEXT} ${BUILDMED_BG}
  ${If} $CreateDesktopShortcut = 1
    ${NSD_Check} $AdvancedDesktop
  ${EndIf}

  ${NSD_CreateCheckbox} 8u 92u -16u 12u "Create a Start menu shortcut"
  Pop $AdvancedStartMenu
  !insertmacro BuildMedUnthemed $AdvancedStartMenu
  !insertmacro BuildMedColours $AdvancedStartMenu ${BUILDMED_TEXT} ${BUILDMED_BG}
  ${If} $CreateStartMenuShortcut = 1
    ${NSD_Check} $AdvancedStartMenu
  ${EndIf}

  Call BuildMedInstallButton
  !insertmacro BuildMedBackButton ${SW_SHOW}
  ${NSD_SetFocus} $AdvancedFolder
  nsDialogs::Show
FunctionEnd

Function AdvancedPageBrowse
  Pop $0 ; nsDialogs pushes the clicked control's handle
  ${NSD_GetText} $AdvancedFolder $0
  nsDialogs::SelectFolderDialog "Choose the folder to install ${PRODUCTNAME} in" "$0"
  Pop $0
  ${If} $0 == error
  ${OrIf} $0 == ""
    Return
  ${EndIf}
  StrCpy $R0 "$0"
  Call BuildMedProductFolder
  ${NSD_SetText} $AdvancedFolder "$R0"
FunctionEnd

; Install folder checks (BuildMedProductFolder, BuildMedCheckInstallDir), kept
; apart so that `tests/install-dir.nsi` can test them without elevation.
!include "${TAURIDIR}\windows\nsis\install-dir.nsh"

; Called from .onInit in every mode, once $INSTDIR is final for this run:
; the default folder, a previous install's folder, or `/D=`. Applies the same
; checks as "Advanced options", without adding a "BuildMed Hub" folder.
; Abort in .onInit quits setup before anything is written.
Function BuildMedCheckInitInstallDir
  Push $0
  StrCpy $R1 ""
  StrCpy $R6 0 ; 1 when the command line has a /D= option
  ; `/D=` as typed. NSIS removes it from $CMDLINE before .onInit, strips
  ; characters it can't use and ignores a relative or empty path (falling
  ; back to the default folder), so the real command line is checked
  ; instead, and a valid `/D=` folder is used exactly as checked.
  ClearErrors
  Call BuildMedRawCommandLine
  Pop $R0
  ${If} ${Errors}
    StrCpy $R1 "The command line is too long for setup to read safely."
    StrCpy $R6 1
  ${Else}
    Call BuildMedRawCmdLineDir
    StrCpy $R6 $R1
    StrCpy $R1 ""
    ${If} $R6 = 1
      StrLen $0 "$R0"
      ${If} $0 = 0
        StrCpy $R1 "/D= needs a folder, such as /D=$PROGRAMFILES64\${PRODUCTNAME}."
      ${Else}
        Call BuildMedCheckInstallDir
        ${If} $R1 == ""
          StrCpy $INSTDIR "$R0"
          StrCpy $CmdLineInstallDir "$R0"
        ${EndIf}
      ${EndIf}
    ${Else}
      StrCpy $R0 "$INSTDIR"
      Call BuildMedCheckInstallDir
    ${EndIf}
  ${EndIf}

  ; A previous install's folder stays put: moving means uninstalling first,
  ; or setup would leave a second copy behind one uninstall entry. Both
  ; folders are compared in canonical form, as Windows compares names.
  ${If} $R1 == ""
    StrCpy $R3 "$R0"
    Call GetPreviousInstallLocation
    ${If} $PreviousInstallDir != ""
      StrCpy $R0 "$PreviousInstallDir"
      Call BuildMedCanonicalPath
      Push $R0
      Push $R3
      Call BuildMedSamePath
      Pop $R2
      ${If} $R2 <> 1
        StrCpy $R1 "${PRODUCTNAME} is already installed in $PreviousInstallDir. To install it in $R3, uninstall it first from Settings > Apps."
      ${EndIf}
    ${EndIf}
    StrCpy $R0 "$R3"
  ${EndIf}

  ${If} $R1 != ""
    ; Only a restored folder (no /D=) gets the "uninstall it first" advice.
    ${If} $R6 <> 1
    ${AndIf} $PreviousInstallDir != ""
      Push "$INSTDIR"
      Push "$PreviousInstallDir"
      Call BuildMedSamePath
      Pop $0
      ${If} $0 = 1
        StrCpy $R1 "${PRODUCTNAME} is installed in $INSTDIR, which setup can't use any more:$\r$\n$R1$\r$\n$\r$\nUninstall it from Settings > Apps, then run setup again."
      ${EndIf}
    ${EndIf}
    ${If} ${Silent}
      !insertmacro WriteErrorToConsole "$R1$\n"
    ${Else}
      MessageBox MB_ICONSTOP|MB_OK "$R1"
    ${EndIf}
    Pop $0
    Abort
  ${EndIf}
  StrCpy $INSTDIR "$R0"
  Pop $0
FunctionEnd

Function AdvancedPageLeave
  ReadRegStr $0 SHCTX "${UNINSTKEY}" "UninstallString"
  ${If} $0 != ""
    ; A previous install is there: its folder is fixed (the field is greyed
    ; out), so keep its exact path, whatever its folder is called.
    Call GetPreviousInstallLocation
    StrCpy $R0 "$PreviousInstallDir"
    Call BuildMedCheckInstallDir
  ${Else}
    ${NSD_GetText} $AdvancedFolder $R0
    ; Names first, on the text as typed (resolving "." and ".." would drop a
    ; trailing dot or space and hide it), once it looks like "X:\...". A
    ; path that doesn't goes straight to BuildMedCheckInstallDir, which says so.
    StrCpy $R1 ""
    StrCpy $0 "$R0" 2 1
    Push $0
    Push ":\"
    Call BuildMedExact
    Pop $1
    ${If} $1 = 1
      Call BuildMedCheckNames
    ${EndIf}
    ${If} $R1 == ""
      Call BuildMedProductFolder
      Call BuildMedCheckInstallDir
    ${EndIf}
  ${EndIf}
  ${If} $R1 != ""
    MessageBox MB_ICONEXCLAMATION|MB_OK "$R1"
    Abort
  ${EndIf}
  ${NSD_SetText} $AdvancedFolder "$R0"
  StrCpy $INSTDIR "$R0"

  ${NSD_GetState} $AdvancedDesktop $1
  ${If} $1 == ${BST_CHECKED}
    StrCpy $CreateDesktopShortcut 1
  ${Else}
    StrCpy $CreateDesktopShortcut 0
  ${EndIf}

  ${NSD_GetState} $AdvancedStartMenu $1
  ${If} $1 == ${BST_CHECKED}
    StrCpy $CreateStartMenuShortcut 1
  ${Else}
    StrCpy $CreateStartMenuShortcut 0
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------------------
; Finish page: the "Run" checkbox, unthemed so that it shows light text.
; A macro, because MUI declares $mui.FinishPage.Run only in MUI_PAGE_FINISH;
; `installer.nsi` inserts it right after that page.

!macro BuildMedFinishPageFunctions
  Function BuildMedFinishPageShow
    !insertmacro BuildMedUnthemed $mui.FinishPage.Run
    SetCtlColors $mui.FinishPage.Run ${BUILDMED_TEXT} ${BUILDMED_BG}
  FunctionEnd
!macroend
