; The finish page when the hub can't be started (#37): a one-page MUI2 setup
; whose "Run" points at a missing exe. `run_tests.py` starts it and
; drives it with window messages (no mouse, keys or captures): Finish must keep
; the page open with the "Start menu" message and "Run" hidden, and a second
; Finish must close it.

Unicode true
RequestExecutionLevel user
!ifndef OUTFILE
  !define OUTFILE "run-as-user-finish-tests.exe"
!endif
OutFile "${OUTFILE}"
Name "BuildMed Hub finish page test"
!ifndef TAURI_PLUGINS
  !error "run_tests.py passes TAURI_PLUGINS, the folder with nsis_tauri_utils.dll"
!endif
!addplugindir "${TAURI_PLUGINS}"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "..\run-as-user.nsh"

!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Run BuildMed Hub"
!define MUI_FINISHPAGE_RUN_FUNCTION RunMainBinary
!insertmacro MUI_PAGE_FINISH
!insertmacro BuildMedFinishPageRunFunctions
!insertmacro MUI_LANGUAGE "English"

Function RunMainBinary
  Push "$EXEDIR\missing\BuildMed Hub.exe"
  Call BuildMedFinishPageRunHub
FunctionEnd

Section
SectionEnd
