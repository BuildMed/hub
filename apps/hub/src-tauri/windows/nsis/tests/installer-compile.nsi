; Compile check and uninstaller test for the non-test installer code (#52).
;
; Includes setup-pages.nsh, machine-folders.nsh (WITHOUT
; BUILDMED_MACHINE_FOLDERS_TEST), run-as-user.nsh and tester-eula.nsh, so
; makensis compiles every installer-only and un.-function. Also writes a real
; uninstaller (/write-uninst=<dir>) that run_tests.py runs silently against a
; %TEMP% fixture to exercise un.BuildMedRemoveTrustAt in Section Uninstall, and
; tests BuildMedRelaunchOldHub (/test-relaunch=<dir>) without touching
; Program Files, ProgramData or HKLM.

Unicode true
RequestExecutionLevel user
SilentInstall silent
SilentUnInstall silent
!ifndef OUTFILE
  !define OUTFILE "installer-compile-tests.exe"
!endif
OutFile "${OUTFILE}"
Name "BuildMed Hub compile check"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "Win\RestartManager.nsh"
!include "nsDialogs.nsh"

!define TAURIDIR "..\..\.."
; Compile-only payload. The anchor fixture exercises the real Rust helper.
!define BM_ANCHOR_EXE "installer-compile.nsi"
!define PRODUCTNAME "BuildMed Hub"
!define MAINBINARYNAME "BuildMed Hub"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\BuildMed Hub"
!define BUILDMED_EULA_ROOT HKCU
!define BUILDMED_EULA_KEY "Software\BuildMed\HubCompileTest"
!define BUILDMED_EULA_FILE "..\tester-eula.txt"

; Template variables and macros provided by installer.nsi / Tauri's console.nsh.
Var InstallerArgs
Var PassiveMode
Var UpdateMode
Var WixSearchResult
Var PreviousInstallDir
Var CmdLineInstallDir
Var CreateDesktopShortcut
Var CreateStartMenuShortcut
Var ShowAdvancedOptions

!macro WriteErrorToConsole msg
  DetailPrint "${msg}"
!macroend

Function GetPreviousInstallLocation
  StrCpy $PreviousInstallDir ""
FunctionEnd

!include "..\tester-eula.nsh"
!include "..\setup-pages.nsh"
!include "..\machine-folders.nsh"
!include "..\run-as-user.nsh"

!insertmacro BuildMedEulaPage
Page custom SetupPageShow SetupPageLeave
Page custom AdvancedPageShow AdvancedPageLeave
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION TestRunMain
!define MUI_PAGE_CUSTOMFUNCTION_SHOW BuildMedFinishPageShow
!insertmacro MUI_PAGE_FINISH
!insertmacro BuildMedFinishPageFunctions
!insertmacro BuildMedFinishPageRunFunctions

!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function TestRunMain
  Push "$INSTDIR\${MAINBINARYNAME}.exe"
  Call BuildMedFinishPageRunHub
FunctionEnd

Section Install
  ; Probe mode: when launched as "BuildMed Hub.exe" by BuildMedRelaunchOldHub,
  ; write our command line to the probe file and exit.
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/probe=" $R1
  ${IfNot} ${Errors}
    FileOpen $0 "$R1.tmp" w
    FileWrite $0 "$R0"
    FileClose $0
    Rename "$R1.tmp" "$R1"
    Return
  ${EndIf}

  ; Write the real uninstaller for run_tests.py to execute on %TEMP% fixtures.
  ClearErrors
  ${GetOptions} $R0 "/write-uninst=" $R1
  ${IfNot} ${Errors}
    WriteUninstaller "$R1\uninst-test.exe"
    Return
  ${EndIf}

  ; Verify canonical SDDL normalization (e.g. numeric SID -> SDDL alias,
  ; and invalid SDDL -> "" so checks fail closed).
  ClearErrors
  ${GetOptions} $R0 "/test-sddl=" $R1
  ${IfNot} ${Errors}
    StrCpy $BuildMedAdmin "${BM_SID_ADMINS}"
    StrCpy $0 "O:$BuildMedAdmin"
    Push "$0${BM_STAGE_DACL}"
    Call BuildMedCanonicalSddl
    Pop $1
    Push $1
    Push "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OIIO;FR;;;OW)"
    Call BuildMedExact
    Pop $2
    Push "NOT-VALID-SDDL"
    Call BuildMedCanonicalSddl
    Pop $3
    FileOpen $0 "$R1" w
    ${If} $2 = 1
    ${AndIf} $3 == ""
      FileWrite $0 "ok$\r$\n"
    ${Else}
      FileWrite $0 "err got=<$1> bad=<$3>$\r$\n"
    ${EndIf}
    FileClose $0
    Return
  ${EndIf}

  ; Simulate a crash before the first install copied its main executable.
  ClearErrors
  ${GetOptions} $R0 "/stage=" $BuildMedInstDir
  ${IfNot} ${Errors}
    ClearErrors
    ${GetOptions} $R0 "/results=" $R3
    ${If} ${Errors}
      StrCpy $R3 ""
    ${EndIf}
    StrCpy $BuildMedAdmin "${TEST_SID}"
    StrCpy $BuildMedTestSid "${TEST_SID}"
    StrCpy $BuildMedMainExe "BuildMed Hub.exe"
    Call BuildMedPrepareInstallDir
    ${If} $R1 != ""
      ${If} $R3 != ""
        FileOpen $0 "$R3" w
        FileWrite $0 "$R1$\r$\n"
        FileClose $0
      ${EndIf}
      SetErrorLevel 1
      Return
    ${EndIf}
    ${GetParameters} $R0
    ClearErrors
    ${GetOptions} $R0 "/clean" $0
    ${IfNotThen} ${Errors} ${|} Return ${|}
    StrCpy $R0 $BuildMedInstDir
    Call BuildMedOpenPath
    StrCpy $BMNtParent $BMNtHandle
    StrCpy $BMNtName ".hub-setup-123"
    StrCpy $BMNtAccess ${BM_DELETE_ACCESS}
    StrCpy $BMNtShare 3
    StrCpy $BMNtDisp ${BM_FILE_CREATE}
    StrCpy $BMNtOpts ${BM_OPT_DIR_NOFOLLOW}
    Push "O:${TEST_SID}${BM_STAGE_DACL}"
    Call BuildMedMakeSD
    Pop $BMNtSD
    Pop $0
    Call BuildMedNtOpen
    System::Call 'kernel32::LocalFree(p $BMNtSD)'
    System::Call 'ntdll::NtClose(p $BMNtParent)'
    ${If} $BMNtStatus <> 0
      ${If} $R3 != ""
        IntFmt $1 "0x%08X" $BMNtStatus
        FileOpen $0 "$R3" w
        FileWrite $0 "create stage failed ($1)$\r$\n"
        FileClose $0
      ${EndIf}
      SetErrorLevel 2
      Return
    ${EndIf}
    FileOpen $0 "$BuildMedInstDir\.hub-setup-123\hub-anchor.exe" w
    FileClose $0
    ; A second setup must not clean a live stage.
    Push $BMNtHandle
    Call BuildMedPrepareInstallDir
    Pop $0
    System::Call 'ntdll::NtClose(p r0)'
    ${IfThen} $R1 == "" ${|} SetErrorLevel 3 ${|}
    Return
  ${EndIf}

  ; Test BuildMedRelaunchOldHub: when $UpdateMode = 1, relaunches
  ; "$INSTDIR\BuildMed Hub.exe" forwarding /ARGS; when 0, launches nothing.
  ClearErrors
  ${GetOptions} $R0 "/test-relaunch=" $R1
  ${IfNot} ${Errors}
    StrCpy $INSTDIR "$R1"
    StrCpy $InstallerArgs '/P /UPDATE /ARGS "--from-abort /probe=$R1\relaunch.txt"'
    StrCpy $UpdateMode 0
    Call BuildMedRelaunchOldHub
    Sleep 300
    ${If} ${FileExists} "$R1\relaunch.txt"
      SetErrorLevel 1
      Return
    ${EndIf}
    StrCpy $UpdateMode 1
    Call BuildMedRelaunchOldHub
    Return
  ${EndIf}

  ; Reference every installer-only function so makensis compiles all of them
  ; without zeroing them out (never executed in tests).
  StrCpy $0 0
  ${If} $0 = 1
    Call BuildMedCheckInitInstallDir
    Call BuildMedEulaInit
    Call BuildMedEulaRecord
    Call BuildMedCheckInstallDirByHandle
    Call BuildMedMachineFolders
  ${EndIf}
SectionEnd

Section Uninstall
  ; Reference un.BuildMedRemoveTrust so makensis compiles it and un.BuildMedProgramData.
  StrCpy $0 0
  ${If} $0 = 1
    Call un.BuildMedRemoveTrust
  ${EndIf}

  ${un.GetParameters} $R2
  ClearErrors
  ${GetOptions} $R2 "/test-sddl=" $R3
  ${IfNot} ${Errors}
    StrCpy $BuildMedAdmin "${BM_SID_ADMINS}"
    StrCpy $0 "O:$BuildMedAdmin"
    Push "$0D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$BuildMedAdmin)(A;OICI;0x1200a9;;;BU)"
    Call un.BuildMedCanonicalSddl
    Pop $1
    Push $1
    Push "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)"
    Call un.BuildMedExact
    Pop $2
    Push "NOT-VALID-SDDL"
    Call un.BuildMedCanonicalSddl
    Pop $3
    FileOpen $0 "$R3" w
    ${If} $2 = 1
    ${AndIf} $3 == ""
      FileWrite $0 "ok$\r$\n"
    ${Else}
      FileWrite $0 "err got=<$1> bad=<$3>$\r$\n"
    ${EndIf}
    FileClose $0
    Return
  ${EndIf}
  ClearErrors
  ${GetOptions} $R2 "/stage=" $BuildMedInstDir
  ${IfNot} ${Errors}
    StrCpy $BuildMedAdmin "${TEST_SID}"
    Call un.BuildMedCleanInstallStages
    Return
  ${EndIf}
  ClearErrors
  ${GetOptions} $R2 "/pd=" $R0
  ${If} ${Errors}
    Return
  ${EndIf}
  ClearErrors
  ${GetOptions} $R2 "/results=" $R3
  ${If} ${Errors}
    Return
  ${EndIf}

  Call un.BuildMedRemoveTrustAt
  FileOpen $0 "$R3" w
  ${If} $R1 == ""
    FileWrite $0 "ok$\r$\n"
  ${Else}
    FileWrite $0 "err $R1$\r$\n"
  ${EndIf}
  FileClose $0
SectionEnd
