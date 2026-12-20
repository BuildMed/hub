; Silent fixture. The runner supplies the SID standing in for BA only on
; unelevated runs. On CI no token default owner is changed.
Unicode true
RequestExecutionLevel user
SilentInstall silent
OutFile "${OUTFILE}"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "Win\RestartManager.nsh"
!define TAURIDIR "..\..\.."
!define BUILDMED_MACHINE_FOLDERS_TEST
!define ARCH "x64"
!include "..\anchor-build.nsh"
!include "..\machine-folders.nsh"

Section
  !ifdef TEST_SID
    StrCpy $BuildMedAdmin "${TEST_SID}"
    StrCpy $BuildMedTestSid "${TEST_SID}"
  !else
    StrCpy $BuildMedAdmin "BA"
  !endif
  StrCpy $BuildMedPF "$EXEDIR\pf"
  StrCpy $BuildMedPD "$EXEDIR\pd"
  StrCpy $BuildMedInstDir "$EXEDIR\pf\BuildMed Hub"
  StrCpy $BuildMedMainExe "BuildMed Hub.exe"
  StrCpy $BuildMedCleanState 1
  Call BuildMedPrepareInstallDir
  ${If} $R1 == ""
    Call BuildMedSetUpMachineFolders
  ${EndIf}
  ${If} $R1 != ""
    FileOpen $0 "$EXEDIR\error.txt" w
    FileWrite $0 "$R1"
    FileClose $0
    SetErrorLevel 1
  ${EndIf}
SectionEnd
