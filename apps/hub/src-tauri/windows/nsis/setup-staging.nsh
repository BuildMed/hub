; Recover the private directory left by an interrupted helper launch.
; The exact descriptor identifies setup's directory. The DELETE open fails
; while a live setup holds it without share-delete. Never recurse or use a
; wildcard deletion: only remove a regular single-link helper and an empty
; directory. Unknown content and links stay for inspection.
!define BM_STAGE_DACL "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$BuildMedAdmin)(A;OIIO;FR;;;OW)"

Var BMStageError
!macro BuildMedStageFunctions un
Function ${un}BuildMedCleanStageChild
  Push $0
  Push $1
  Push $2
  Push $3
  !insertmacro BuildMedStageName "${un}" $R4 $0 $1
  ${IfThen} $1 <> 1 ${|} Goto stage_done ${|}
  StrCpy $BMNtParent $BMLHandle
  StrCpy $BMNtName $R4
  StrCpy $BMNtAccess ${BM_DELETE_ACCESS}
  StrCpy $BMNtShare 0
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  StrCpy $BMNtOpts ${BM_OPT_DIR_NOFOLLOW}
  StrCpy $BMNtSD 0
  Call ${un}BuildMedNtOpen
  ${IfThen} $BMNtStatus <> 0 ${|} Goto stage_left ${|}
  StrCpy $0 $BMNtHandle
  Push $0
  Call ${un}BuildMedHandleInfo
  IntOp $1 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
  ${If} $1 <> 0
  ${OrIf} $BMLinks <> 1
    Goto stage_refuse
  ${EndIf}
  Push $0
  Push ${BM_SI_OWNER_DACL}
  Call ${un}BuildMedSddlOf
  Pop $2
  StrCpy $1 "O:$BuildMedAdmin"
  Push "$1${BM_STAGE_DACL}"
  Call ${un}BuildMedCanonicalSddl
  Pop $1
  StrLen $3 $1
  ${IfThen} $3 = 0 ${|} Goto stage_refuse ${|}
  Push $2
  Push $1
  Call ${un}BuildMedExact
  Pop $1
  ${IfThen} $1 <> 1 ${|} Goto stage_refuse ${|}

  StrCpy $BMNtParent $0
  StrCpy $BMNtName "hub-anchor.exe"
  StrCpy $BMNtOpts ${BM_OPT_ANY}
  Call ${un}BuildMedNtOpen
  ${If} $BMNtStatus = 0
    StrCpy $1 $BMNtHandle
    Push $1
    Call ${un}BuildMedHandleInfo
    IntOp $2 $BMAttrs & ${BM_ATTR_DIRECTORY_OR_REPARSE}
    ${If} $2 = 0
    ${AndIf} $BMLinks = 1
      !insertmacro BuildMedDeleteByHandle r1 r2 $3
    ${Else}
      StrCpy $2 0
    ${EndIf}
    System::Call 'ntdll::NtClose(p r1)'
    ${IfThen} $2 = 0 ${|} Goto stage_refuse ${|}
  ${ElseIf} $BMNtStatus <> ${BM_STATUS_OBJECT_NAME_NOT_FOUND}
    Goto stage_refuse
  ${EndIf}
  !insertmacro BuildMedDeleteByHandle r0 r1 $2
  ${IfThen} $1 = 0 ${|} Goto stage_refuse ${|}
  System::Call 'ntdll::NtClose(p r0)'
  Goto stage_done

  stage_refuse:
  System::Call 'ntdll::NtClose(p r0)'
  stage_left:
  StrCpy $BMStageError "Setup left $BuildMedInstDir\$R4 in place. Check its contents and permissions or close other setup processes."
  DetailPrint "$BMStageError"
  stage_done:
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; $BMLHandle is the verified install folder. Setup stops on a failed
; cleanup. Uninstall reports it and leaves anything it couldn't remove.
Function ${un}BuildMedCleanStages
  StrCpy $BMStageError ""
  GetFunctionAddress $BMLCallback ${un}BuildMedCleanStageChild
  Call ${un}BuildMedForEachChild
  ${If} ${Errors}
    StrCpy $BMStageError "Setup can't list $BuildMedInstDir for leftover setup folders."
    DetailPrint "$BMStageError"
  ${EndIf}
FunctionEnd
!macroend
!insertmacro BuildMedStageFunctions ""

!ifndef BUILDMED_MACHINE_FOLDERS_TEST
!insertmacro BuildMedStageFunctions "un."

; Reopen the walked folder for READ_CONTROL and require the install DACL.
; Even an uninstaller started with a different _?= path gets no wider scope.
Function un.BuildMedCleanInstallStages
  Push $R0
  Push $R1
  Push $R4
  Push $R5
  Push $0
  Push $1
  StrCpy $R0 $BuildMedInstDir
  StrCpy $BuildMedIntent 0
  Call un.BuildMedOpenPath
  ${IfThen} $R1 != "" ${|} Goto un_stage_done ${|}
  StrCpy $BMNtParent $BMNtHandle
  StrCpy $BMNtName ""
  StrCpy $BMNtAccess ${BM_INSPECT_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  StrCpy $BMNtOpts ${BM_OPT_DIR_NOFOLLOW}
  StrCpy $BMNtSD 0
  Call un.BuildMedNtOpen
  System::Call 'ntdll::NtClose(p $BMNtParent)'
  ${IfThen} $BMNtStatus <> 0 ${|} Goto un_stage_done ${|}
  StrCpy $BMLHandle $BMNtHandle
  Push $BMLHandle
  Push ${BM_SI_OWNER_DACL}
  Call un.BuildMedSddlOf
  Pop $1
  StrCpy $0 "O:$BuildMedAdmin"
  Push "$0D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$BuildMedAdmin)(A;OICI;0x1200a9;;;BU)"
  Call un.BuildMedCanonicalSddl
  Pop $0
  StrLen $R0 $0
  ${If} $R0 > 0
    Push $1
    Push $0
    Call un.BuildMedExact
    Pop $0
    ${IfThen} $0 = 1 ${|} Call un.BuildMedCleanStages ${|}
  ${EndIf}
  System::Call 'ntdll::NtClose(p $BMLHandle)'
  un_stage_done:
  Pop $1
  Pop $0
  Pop $R5
  Pop $R4
  Pop $R1
  Pop $R0
FunctionEnd
!endif
