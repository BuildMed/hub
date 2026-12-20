; Recognise only the canonical decimal process ID that setup writes.
; The early folder picker defers these names to the handle and ACL checks.
!ifndef BM_STAGE_NAME_DEFINED
!define BM_STAGE_NAME_DEFINED
!define BM_STAGE_PREFIX ".hub-setup-"
!macro BuildMedStageName un name scratch result
  StrLen ${scratch} "${BM_STAGE_PREFIX}"
  StrCpy ${scratch} ${name} "" ${scratch}
  IntFmt ${scratch} "%u" ${scratch}
  Push "${BM_STAGE_PREFIX}${scratch}"
  Push ${name}
  Call ${un}BuildMedExact
  Pop ${result}
  ${IfThen} ${scratch} = 0 ${|} StrCpy ${result} 0 ${|}
!macroend
!endif
