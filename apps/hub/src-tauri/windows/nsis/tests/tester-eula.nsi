; The tester licence page (#73): a one-page MUI2 setup with setup's licence
; page and its accepted-version marker, under a test key in HKCU.
; `run_tests.py` starts it and drives it with window messages (no mouse, keys
; or captures): with no marker or an old one, the page shows the licence and
; "I accept", and accepting records the version; with the current version the
; page is skipped; Cancel records nothing; a silent run without the current
; version stops with exit code 2.
;
; -DEULA_KEY=<key under HKCU> (required), -DRESULTS=<file> (required).

Unicode true
RequestExecutionLevel user
!ifndef OUTFILE
  !define OUTFILE "tester-eula-tests.exe"
!endif
OutFile "${OUTFILE}"
Name "BuildMed Hub licence page test"

!include "MUI2.nsh"
!include "LogicLib.nsh"

!define BUILDMED_EULA_ROOT HKCU
!define BUILDMED_EULA_KEY "${EULA_KEY}"
!define BUILDMED_EULA_FILE "..\tester-eula.txt"
!include "..\tester-eula.nsh"

!define MUI_PAGE_CUSTOMFUNCTION_SHOW TestEulaShown
!insertmacro BuildMedEulaPage
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function TestEulaShown
  FileOpen $0 "${RESULTS}" a
  FileSeek $0 0 END
  FileWrite $0 "shown$\r$\n"
  FileClose $0
FunctionEnd

Function .onInit
  Call BuildMedEulaInit
FunctionEnd

Section
  SetAutoClose true
  Call BuildMedEulaRecord
  FileOpen $0 "${RESULTS}" a
  FileSeek $0 0 END
  FileWrite $0 "installed$\r$\n"
  FileClose $0
SectionEnd
