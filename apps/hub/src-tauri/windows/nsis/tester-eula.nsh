; BuildMed Hub: the tester licence page (#73, docs/legal/tester-eula.md).
;
; First-party, included by `installer.nsi`. Setup shows the licence, with an
; "I accept" button, before anything is installed, in interactive and passive
; (`/P`, the updater's) setups alike. Once it has installed, setup stores the
; version accepted; the page is skipped while that matches
; BUILDMED_EULA_VERSION, so an update shows it again only when the text
; changes. A silent setup (`/S`) can't show it, so one without a matching
; version stops before writing anything.
;
; The includer defines BUILDMED_EULA_ROOT and BUILDMED_EULA_KEY (the setup:
; SHCTX, which is HKLM for the per-machine install, and the install-location
; key that a real uninstall deletes), and BUILDMED_EULA_FILE, the text.

; The licence's version. `scripts/eula.py --check` fails unless it matches the
; "Version" line of docs/legal/tester-eula.md.
!define BUILDMED_EULA_VERSION "tester-2"
!define BUILDMED_EULA_VALUE "AcceptedLicence"

!ifndef BUILDMED_EULA_ROOT
  !error "BuildMed: define BUILDMED_EULA_ROOT before tester-eula.nsh"
!endif
!ifndef BUILDMED_EULA_KEY
  !error "BuildMed: define BUILDMED_EULA_KEY before tester-eula.nsh"
!endif
!ifndef BUILDMED_EULA_FILE
  !error "BuildMed: define BUILDMED_EULA_FILE before tester-eula.nsh"
!endif

; The version this machine accepted, read in .onInit ("" for none). It is
; compared case-sensitively (S== and S!=; LogicLib's == ignores case).
Var BuildMedEulaAccepted

; The page. Insert it where the licence belongs in the page order.
!macro BuildMedEulaPage
  !define MUI_PAGE_HEADER_TEXT "BuildMed Tester Licence"
  !define MUI_PAGE_HEADER_SUBTEXT "Please read it before you install BuildMed Hub."
  !define MUI_LICENSEPAGE_TEXT_TOP "Version ${BUILDMED_EULA_VERSION}. Scroll down to read all of it."
  !define MUI_LICENSEPAGE_TEXT_BOTTOM "Select I accept to agree to it and continue. If you don't agree, select Cancel: nothing is installed."
  !define MUI_LICENSEPAGE_BUTTON "I &accept"
  !define MUI_PAGE_CUSTOMFUNCTION_PRE BuildMedEulaPagePre
  !insertmacro MUI_PAGE_LICENSE "${BUILDMED_EULA_FILE}"
!macroend

; Call from .onInit, once the registry context is set. Reads the accepted
; version, and stops a silent setup that can't show the licence.
Function BuildMedEulaInit
  ClearErrors
  ReadRegStr $BuildMedEulaAccepted ${BUILDMED_EULA_ROOT} "${BUILDMED_EULA_KEY}" "${BUILDMED_EULA_VALUE}"
  ${If} ${Errors}
    StrCpy $BuildMedEulaAccepted ""
  ${EndIf}
  ${If} ${Silent}
  ${AndIf} $BuildMedEulaAccepted S!= "${BUILDMED_EULA_VERSION}"
    !ifmacrodef WriteErrorToConsole
      !insertmacro WriteErrorToConsole "Setup needs you to accept the BuildMed Tester Licence (version ${BUILDMED_EULA_VERSION}), which a silent install can't show. Run setup without /S.$\n"
    !endif
    SetErrorLevel 2
    Abort
  ${EndIf}
FunctionEnd

Function BuildMedEulaPagePre
  ${If} $BuildMedEulaAccepted S== "${BUILDMED_EULA_VERSION}"
    Abort
  ${EndIf}
FunctionEnd

; Call from the install section once the install is registered. Setup only
; gets there after the page's "I accept", or with this version already stored.
Function BuildMedEulaRecord
  ClearErrors
  WriteRegStr ${BUILDMED_EULA_ROOT} "${BUILDMED_EULA_KEY}" "${BUILDMED_EULA_VALUE}" "${BUILDMED_EULA_VERSION}"
  ${If} ${Errors}
    DetailPrint "Setup couldn't record the accepted licence version; the next update will show the licence again."
  ${Else}
    StrCpy $BuildMedEulaAccepted "${BUILDMED_EULA_VERSION}"
  ${EndIf}
FunctionEnd
