; BuildMed setup, ADRs 0004 and 0005. Called with the protected folders
; still open, after checking every child and before replacing the old hub.
; The Rust helper parses and merges bounded JSON. Setup owns all file I/O
; and gives it just the old file as stdin and the fresh file as stdout.

; $BMNtHandle in, $4 = 1 only for an ordinary file with setup's inherited
; permissions. Check the actual handle used for I/O, including on recovery.
Function BuildMedAnchorFile
  Push $BMNtHandle
  Call BuildMedHandleInfo
  IntOp $4 $BMAttrs & ${BM_ATTR_DIRECTORY_OR_REPARSE}
  ${If} $4 <> 0
  ${OrIf} $BMLinks <> 1
    StrCpy $4 0
    Return
  ${EndIf}
  Push $BMNtHandle
  Push ${BM_SI_OWNER_DACL}
  Call BuildMedSddlOf
  Pop $5
  StrCpy $4 "O:$BuildMedAdmin"
  Push $5
  Push "$4D:(A;ID;FA;;;SY)(A;ID;FA;;;$BuildMedAdmin)(A;ID;FR;;;BU)"
  Call BuildMedExact
  Pop $4
  ${If} $4 <> 1
    Push $5
    Push "O:SYD:(A;ID;FA;;;SY)(A;ID;FA;;;$BuildMedAdmin)(A;ID;FR;;;BU)"
    Call BuildMedExact
    Pop $4
  ${EndIf}
FunctionEnd

; $0 temporary file, $1 existing anchor (0 if absent), $2 private staging
; directory. Out: $4 = helper exit code, or 1 for a launch/wait failure.
Function BuildMedMergeAnchor
  StrCpy $4 1
  System::Call 'kernel32::SetHandleInformation(p r0, i 1, i 1)i.r5'
  ${IfThen} $5 = 0 ${|} Return ${|}
  StrCpy $6 '"$2\hub-anchor.exe" --new'
  ${If} $1 <> 0
    System::Call 'kernel32::SetHandleInformation(p r1, i 1, i 1)i.r5'
    ${IfThen} $5 = 0 ${|} Return ${|}
    StrCpy $6 '"$2\hub-anchor.exe" --merge'
  ${EndIf}
  ; STARTF_USESTDHANDLES. No shell, console window or executable search.
  System::Call '*(&l4, p, p, p, i, i, i, i, i, i, i, i 0x100, &i2, &i2, p, p r1, p r0, p 0)p.r7'
  System::Call '*(p, p, i, i)p.r8'
  StrCpy $9 "$2\hub-anchor.exe"
  System::Call 'kernel32::CreateProcessW(w r9, w r6, p 0, p 0, i 1, i 0x08000000, p 0, w r2, p r7, p r8)i.r5'
  ${If} $5 <> 0
    System::Call '*$8(p .r5, p .r6)'
    System::Call 'kernel32::CloseHandle(p r6)'
    System::Call 'kernel32::WaitForSingleObject(p r5, i -1)i.r6'
    ${If} $6 = 0
      System::Call 'kernel32::GetExitCodeProcess(p r5, *i .r9)i.r6'
      ${IfThen} $6 <> 0 ${|} StrCpy $4 $9 ${|}
    ${EndIf}
    System::Call 'kernel32::CloseHandle(p r5)'
  ${EndIf}
  System::Free $8
  System::Free $7
FunctionEnd

; Out: $R1 empty on success, otherwise the message shown by BuildMedMachineFolders.
Function BuildMedRaiseAnchor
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
  Push $R0
  StrCpy $0 0
  StrCpy $1 0
  StrCpy $3 0
  StrCpy $R1 "Setup can't prepare the machine trust file in $BuildMedPD\BuildMed\Hub\trust."

  ; The one temporary name serialises writers. Acquire it BEFORE reading
  ; the anchor. A competing setup can't open a live temporary exclusively.
  StrCpy $BMNtParent $BMHTrust
  StrCpy $BMNtName "anchor.tmp"
  StrCpy $BMNtAccess ${BM_DELETE_ACCESS}
  StrCpy $BMNtShare 0
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  ; FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | SYNCHRONOUS_IO_NONALERT
  StrCpy $BMNtOpts 0x200060
  StrCpy $BMNtSD 0
  Call BuildMedNtOpen
  ${If} $BMNtStatus = 0
    Call BuildMedAnchorFile
    ${If} $4 = 1
      !insertmacro BuildMedDeleteByHandle $BMNtHandle r4 $5
    ${EndIf}
    System::Call 'ntdll::NtClose(p $BMNtHandle)'
    ${IfThen} $4 <> 1 ${|} Goto anchor_done ${|}
  ${ElseIf} $BMNtStatus <> ${BM_STATUS_OBJECT_NAME_NOT_FOUND}
    Goto anchor_done
  ${EndIf}

  ; Set the owner explicitly even when the admin token defaults to the
  ; individual user. Leave the DACL absent to inherit from trust\.
  Push "O:$BuildMedAdmin"
  Call BuildMedMakeSD
  Pop $BMNtSD
  Pop $5
  ${IfThen} $BMNtSD = 0 ${|} Goto anchor_done ${|}
  StrCpy $BMNtDisp ${BM_FILE_CREATE}
  StrCpy $BMNtAccess 0x130082 ; DELETE | READ_CONTROL | SYNCHRONIZE | READ_ATTRIBUTES | WRITE_DATA
  Call BuildMedNtOpen
  System::Call 'kernel32::LocalFree(p $BMNtSD)'
  StrCpy $BMNtSD 0
  ${IfThen} $BMNtStatus <> 0 ${|} Goto anchor_done ${|}
  StrCpy $0 $BMNtHandle
  Call BuildMedAnchorFile
  ${IfThen} $4 <> 1 ${|} Goto anchor_done ${|}

  StrCpy $BMNtName "anchor.json"
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  StrCpy $BMNtShare 5 ; share read and delete, never write
  StrCpy $BMNtAccess 0x120089 ; FILE_GENERIC_READ
  Call BuildMedNtOpen
  ${If} $BMNtStatus = 0
    StrCpy $1 $BMNtHandle
    Call BuildMedAnchorFile
    ${If} $4 <> 1
      StrCpy $R1 "Setup can't trust the owner or permissions of anchor.json."
      Goto anchor_done
    ${EndIf}
  ${ElseIf} $BMNtStatus <> ${BM_STATUS_OBJECT_NAME_NOT_FOUND}
    Goto anchor_done
  ${EndIf}

  ; Use a fresh directory in the verified install folder. OWNER RIGHTS
  ; suppresses a file owner's implicit WRITE_DAC even if the admin token
  ; defaults to the individual account rather than Administrators.
  StrLen $4 $BuildMedInstDir
  IntOp $4 $4 + 48 ; staging component, helper name and command line
  ${IfThen} $4 >= ${NSIS_MAX_STRLEN} ${|} Goto anchor_done ${|}
  StrCpy $R0 $BuildMedInstDir
  Call BuildMedOpenPath
  ${IfThen} $R1 != "" ${|} Goto anchor_done ${|}
  StrCpy $R1 "Setup can't run the machine trust helper."
  StrCpy $BMNtParent $BMNtHandle
  Push $BMNtParent
  Call BuildMedHandleInfo
  ${If} $BMInstIdValid <> 1
  ${OrIf} $BMAttrs = -1
  ${OrIf} $BMInstVol <> $BMVolSerial
  ${OrIf} $BMInstIdHi <> $BMFileIdHi
  ${OrIf} $BMInstIdLo <> $BMFileIdLo
    System::Call 'ntdll::NtClose(p $BMNtParent)'
    Goto anchor_done
  ${EndIf}
  System::Call 'kernel32::GetCurrentProcessId()i.r5'
  StrCpy $BMNtName ".hub-setup-$5"
  StrCpy $2 "$BuildMedInstDir\$BMNtName"
  StrCpy $BMNtDisp ${BM_FILE_CREATE}
  StrCpy $BMNtAccess ${BM_DELETE_ACCESS}
  StrCpy $BMNtShare 3
  StrCpy $BMNtOpts ${BM_OPT_DIR_NOFOLLOW}
  StrCpy $4 "O:$BuildMedAdmin"
  Push "$4D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$BuildMedAdmin)(A;OIIO;FR;;;OW)"
  Call BuildMedMakeSD
  Pop $BMNtSD
  Pop $5
  ${If} $BMNtSD = 0
    System::Call 'ntdll::NtClose(p $BMNtParent)'
    Goto anchor_done
  ${EndIf}
  Call BuildMedNtOpen
  System::Call 'kernel32::LocalFree(p $BMNtSD)'
  StrCpy $BMNtSD 0
  System::Call 'ntdll::NtClose(p $BMNtParent)'
  ${IfThen} $BMNtStatus <> 0 ${|} Goto anchor_done ${|}
  StrCpy $3 $BMNtHandle
  ClearErrors
  File "/oname=$2\hub-anchor.exe" "${BM_ANCHOR_EXE}"
  ${IfThen} ${Errors} ${|} Goto anchor_done ${|}
  Call BuildMedMergeAnchor
  ${If} $4 = 11
    DetailPrint "Keeping the newer machine trust anchor."
    StrCpy $R1 ""
    Goto anchor_done
  ${ElseIf} $4 = 12
    StrCpy $R1 "Setup can't verify anchor.json against this release or save the combined trust data within its limits. The original was left in place."
    Goto anchor_done
  ${ElseIf} $4 <> 10
    Goto anchor_done
  ${EndIf}

  ; Check the contents again after the helper ran. In particular, another
  ; name for either open file must not survive the replacement.
  Push $BMHTrust
  Push "$BuildMedPD\BuildMed\Hub\trust"
  Push ${BM_ALLOW_TRUST}
  Call BuildMedCheckTree
  Pop $R1
  ${IfThen} $R1 != "" ${|} Goto anchor_done ${|}
  StrCpy $R1 "Setup can't save the machine trust anchor."
  System::Call 'kernel32::GetFileSizeEx(p r0, *l .r5)i.r4'
  ${If} $4 = 0
  ${OrIf} $5 <= 0
  ${OrIf} $5 > 4194304
    Goto anchor_done
  ${EndIf}
  System::Call 'kernel32::FlushFileBuffers(p r0)i.r4'
  ${IfThen} $4 = 0 ${|} Goto anchor_done ${|}
  ; 32-bit NSIS: FILE_RENAME_INFORMATION_EX, replace + POSIX semantics,
  ; RootDirectory = pinned trust handle, 11 UTF-16 units without the NUL.
  System::Call '*(i 3, p $BMHTrust, i 22, &w12 "anchor.json")p.r5'
  System::Call '*(p, p)p.r6'
  System::Call 'ntdll::NtSetInformationFile(p r0, p r6, p r5, i 34, i 65)i.r4'
  System::Free $6
  System::Free $5
  ${IfThen} $4 <> 0 ${|} Goto anchor_done ${|}
  ; Once renamed, even a failed final flush must never delete the anchor.
  System::Call 'kernel32::FlushFileBuffers(p r0)i.r4'
  System::Call 'ntdll::NtClose(p r0)'
  StrCpy $0 0
  ${IfThen} $4 <> 0 ${|} StrCpy $R1 "" ${|}

  anchor_done:
  ${If} $3 <> 0
    Delete "$2\hub-anchor.exe"
    !insertmacro BuildMedDeleteByHandle r3 r4 $5
    System::Call 'ntdll::NtClose(p r3)'
    ${If} $4 = 0
      DetailPrint "Setup left $2 in place (error $5)."
    ${EndIf}
  ${EndIf}
  ${If} $1 <> 0
    System::Call 'ntdll::NtClose(p r1)'
  ${EndIf}
  ${If} $0 <> 0
    !insertmacro BuildMedDeleteByHandle r0 r4 $5
    System::Call 'ntdll::NtClose(p r0)'
    ${If} $4 = 0
      StrCpy $R1 "Setup couldn't remove anchor.tmp (error $5)."
    ${EndIf}
  ${EndIf}
  Pop $R0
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
