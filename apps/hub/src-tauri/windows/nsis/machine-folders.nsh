; BuildMed Hub: the machine-wide folders and their permissions (ADR 0004,
; "Machine-wide folders").
;
; First-party. Included by `installer.nsi`, and by `tests/machine-folders.nsi`,
; which runs it on folders in %TEMP%. Needs LogicLib and Win\RestartManager.nsh.
;
; Setup runs elevated and builds, from the top down:
;
;   %ProgramFiles%\BuildMed\             protected parent, Users read and traverse
;     Library\                           Users create folders; Modify inherited below
;   %ProgramData%\BuildMed\              protected parent
;     Hub\                               protected parent
;       state\                           protected, Users read and traverse
;         index\  locks\                 Users create files; Modify inherited by files
;       trust\                           protected, Users read only
;
; Every path is opened by handle, one component at a time, relative to its
; parent's handle (NtCreateFile with RootDirectory, OBJ_DONT_REPARSE and
; FILE_OPEN_REPARSE_POINT), so no name is resolved twice and a reparse point
; is refused, never followed. A missing folder is created by that same call,
; with its final security descriptor, so it never exists with inherited
; permissions. An existing folder must not be a reparse point, must be owned
; by Administrators or SYSTEM, and must give untrusted principals (anyone but
; SYSTEM, Administrators and TrustedInstaller) no more than the table gives
; Users. Only then is it compared with the table, and rewritten through its
; own handle with NtSetSecurityObject if it differs, which changes that folder
; only: nothing propagates to existing children by name (no icacls, no
; SetNamedSecurityInfo, no SetSecurityInfo).
;
; Setup's folder handles carry only rights that Windows doesn't check sharing
; for, so a user holding a folder open can't make setup fail to open it; the
; price is that those handles don't stop a rename either. What stops one is
; the ACLs: every managed BuildMed folder (including the BuildMed parents
; %ProgramFiles%\BuildMed\, %ProgramData%\BuildMed\, %ProgramData%\BuildMed\Hub\
; and state\) is checked to give untrusted principals no DELETE or
; FILE_DELETE_CHILD, and setup does all its work through the handles, never by
; name again. The OS roots (%ProgramFiles%, %ProgramData% and the drive root
; above them) are walked by handle (refusing reparse points) rather than
; DACL-checked; they rely on Windows' default ACLs, which give Users no
; FILE_DELETE_CHILD there.

!define BM_READ_CONTROL 0x20000
!define BM_FILE_LIST_DIRECTORY 0x1
!define BM_FILE_READ_ATTRIBUTES 0x80
!define BM_SYNCHRONIZE 0x100000
; READ_CONTROL | WRITE_DAC | WRITE_OWNER | SYNCHRONIZE | FILE_READ_ATTRIBUTES:
; what setup holds on a folder it manages. None of these count for sharing,
; so a user holding a folder open with no sharing can't make the open fail.
!define BM_FOLDER_ACCESS 0x1E0080
; SYNCHRONIZE | FILE_READ_ATTRIBUTES: a path component on the way down.
!define BM_TRAVERSE_ACCESS 0x100080
; SYNCHRONIZE | FILE_LIST_DIRECTORY: a second handle, only to list a folder.
!define BM_LIST_ACCESS 0x100001
!define BM_STATUS_SHARING_VIOLATION 0xC0000043
; READ_CONTROL | SYNCHRONIZE | FILE_READ_ATTRIBUTES
!define BM_INSPECT_ACCESS 0x120080
; DELETE | READ_CONTROL | SYNCHRONIZE | FILE_READ_ATTRIBUTES
!define BM_DELETE_ACCESS 0x130080
; FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT
!define BM_OPT_DIR 0x21
; FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT
!define BM_OPT_ANY 0x200020
; ... | FILE_DIRECTORY_FILE
!define BM_OPT_DIR_NOFOLLOW 0x200021
!define BM_FILE_OPEN_FOR_BACKUP_INTENT 0x4000
!define BM_FILE_OPEN 1
!define BM_FILE_CREATE 2
!define BM_STATUS_OBJECT_NAME_NOT_FOUND 0xC0000034
!define BM_STATUS_OBJECT_PATH_NOT_FOUND 0xC000003A
!define BM_STATUS_OBJECT_NAME_COLLISION 0xC0000035
!define BM_STATUS_NOT_A_DIRECTORY 0xC0000103
!define BM_ATTR_DIRECTORY 0x10
!define BM_ATTR_REPARSE_POINT 0x400
!define /math BM_ATTR_DIRECTORY_OR_REPARSE ${BM_ATTR_DIRECTORY} | ${BM_ATTR_REPARSE_POINT}
!define BM_FILE_DISPOSITION_INFO_EX 21
; FILE_DISPOSITION_FLAG_DELETE | POSIX_SEMANTICS | IGNORE_READONLY_ATTRIBUTE
!define BM_DELETE_FLAGS 0x13
; OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION
!define BM_SI_OWNER_DACL 5
!define BM_SI_DACL 4
!define BM_SE_FILE_OBJECT 1
!define BM_SDDL_REVISION_1 1
; What each folder's table row gives Users on the folder itself, which is the
; most any untrusted principal may already have on an existing folder.
; FILE_GENERIC_READ | FILE_GENERIC_EXECUTE: read and traverse.
!define BM_ALLOW_PARENT 0x1200A9
; ... | FILE_ADD_SUBDIRECTORY: and create folders.
!define BM_ALLOW_LIBRARY 0x1200AD
; ... | FILE_ADD_FILE: and create files.
!define BM_ALLOW_STORE 0x1200AB
; FILE_GENERIC_READ: read only.
!define BM_ALLOW_TRUST 0x120089
!define BM_SID_SYSTEM "S-1-5-18"
!define BM_SID_ADMINS "S-1-5-32-544"
!define BM_SID_TRUSTED_INSTALLER "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
!define BM_LISTING_SIZE 65536
!define BM_LIST_RETRIES 5
!define BM_LIST_RETRY_MS 250
!define BM_MAX_TREE_DEPTH 32
!define BM_SDDL_TOO_LONG "<TOO_LONG>"

!macro BuildMedExactFunction un
Function ${un}BuildMedExact
  Exch $0 ; second string
  Exch
  Exch $1 ; first string
  Push $2
  System::Call 'kernel32::CompareStringOrdinal(w r1, i -1, w r0, i -1, i 0) i .r2'
  ${If} $2 = 2
    StrCpy $0 1
  ${Else}
    StrCpy $0 0
  ${EndIf}
  Pop $2
  Pop $1
  Exch $0
FunctionEnd
!macroend
!ifndef BUILDMED_EXACT_DEFINED
  !define BUILDMED_EXACT_DEFINED
  !insertmacro BuildMedExactFunction ""
!endif
!ifndef BUILDMED_MACHINE_FOLDERS_TEST
  !ifndef BUILDMED_UN_EXACT_DEFINED
    !define BUILDMED_UN_EXACT_DEFINED
    !insertmacro BuildMedExactFunction "un."
  !endif
!endif

; Inputs of BuildMedSetUpMachineFolders.
Var BuildMedPF          ; %ProgramFiles% (the 64-bit one)
Var BuildMedPD          ; %ProgramData%
Var BuildMedCleanState  ; 1: no hub runs in any session, so state\ may be repaired
; "BA" in the installer. The tests run unelevated, where a folder can't be
; given to Administrators, so they use the current user's SID instead (and
; trust it like Administrators).
Var BuildMedAdmin
Var BuildMedTestSid     ; empty in the installer
; Outputs.
Var BuildMedRewrites    ; how many existing folders were rewritten
Var BuildMedLeft        ; what state\ repair couldn't remove, one per line (may be cut short)
Var BuildMedLeftCount   ; how many, each also written to the log as it happens
; FILE_OPEN_FOR_BACKUP_INTENT once the backup and restore privileges are on.
Var BuildMedIntent

; BuildMedNtOpen's inputs and outputs.
Var BMNtParent
Var BMNtName
Var BMNtAccess
Var BMNtShare
Var BMNtDisp
Var BMNtOpts
Var BMNtSD
Var BMNtHandle
Var BMNtStatus

; BuildMedHandleInfo's outputs.
Var BMAttrs
Var BMLinks
Var BMVolSerial
Var BMFileIdHi
Var BMFileIdLo

; Checked install folder's identity (volume serial + file ID), used to reject
; NTFS short-name aliases of %ProgramFiles%\BuildMed.
Var BMInstIdValid
Var BMInstVol
Var BMInstIdHi
Var BMInstIdLo
Var BuildMedInstDir
Var BuildMedMainExe
Var BuildMedInstDirRewritten

; Bitmask of privileges enabled by the current setup operation (1=Backup,
; 2=Restore, 4=TakeOwnership), so cleanup disables only what was enabled and
; checks every disable result.
Var BMPrivEnabled
Var BMCheckIO
Var BMTreeAllow
Var BMTreeDepth
Var BMChildCount

; BuildMedMachineFolder's inputs.
Var BMFParent
Var BMFName
Var BMFPath
Var BMFSD
Var BMFWant
Var BMFAllow

; The folders' handles, and the security descriptors setup gives them.
Var BMHPFRoot
Var BMHPDRoot
Var BMHPFBuildMed
Var BMHLibrary
Var BMHPDBuildMed
Var BMHHub
Var BMHState
Var BMHIndex
Var BMHLocks
Var BMHTrust
Var BMSDParent
Var BMSDLibrary
Var BMSDStore
Var BMSDTrust
Var BMWantParent
Var BMWantLibrary
Var BMWantStore
Var BMWantTrust
Var BMWantFile

; Opens one name with NtCreateFile. In: $BMNtParent (a folder handle, or 0
; for a full NT path), $BMNtName (a single component when there is a
; parent), $BMNtAccess, $BMNtShare, $BMNtDisp, $BMNtOpts, $BMNtSD (a security
; descriptor for a new object, or 0). Out: $BMNtStatus (the NTSTATUS, 0 on
; success) and $BMNtHandle (0 on failure). With a parent, OBJ_DONT_REPARSE
; makes the open fail rather than follow a reparse point while parsing.
!macro BuildMedNtOpenFunction un
Function ${un}BuildMedNtOpen
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  StrLen $0 $BMNtName
  IntOp $1 $0 * 2
  IntOp $0 $0 + 1
  Push $BMNtName
  System::Call '*(&w$0 s)p.r2'
  System::Call '*(&i2 r1, &i2 r1, p r2)p.r3'
  ; OBJ_CASE_INSENSITIVE, plus OBJ_DONT_REPARSE below a parent.
  ${If} $BMNtParent = 0
    StrCpy $4 0x40
  ${Else}
    StrCpy $4 0x1040
  ${EndIf}
  System::Call '*(i 24, p $BMNtParent, p r3, i r4, p $BMNtSD, p 0)p.r5'
  System::Call '*(p 0, p 0)p.r4'
  StrCpy $0 0
  System::Call 'ntdll::NtCreateFile(*p .r0, i $BMNtAccess, p r5, p r4, p 0, i 0, i $BMNtShare, i $BMNtDisp, i $BMNtOpts, p 0, i 0)i.r1'
  StrCpy $BMNtStatus $1
  ${If} $1 = 0
    StrCpy $BMNtHandle $0
  ${Else}
    StrCpy $BMNtHandle 0
  ${EndIf}
  System::Free $4
  System::Free $5
  System::Free $3
  System::Free $2
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
!macroend
!insertmacro BuildMedNtOpenFunction ""
!ifndef BUILDMED_MACHINE_FOLDERS_TEST
  !insertmacro BuildMedNtOpenFunction "un."
!endif

; Stack in: a handle. Out: $BMAttrs, $BMLinks, $BMVolSerial, $BMFileIdHi and
; $BMFileIdLo, with $BMAttrs and $BMLinks set to -1 if Windows can't say.
!macro BuildMedHandleInfoFunction un
Function ${un}BuildMedHandleInfo
  Exch $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  System::Call '*(&i52)p.r1'
  System::Call 'kernel32::GetFileInformationByHandle(p r0, p r1)i.r2'
  ${If} $2 <> 0
    ; BY_HANDLE_FILE_INFORMATION: dwFileAttributes at 0,
    ; dwVolumeSerialNumber at 28, nNumberOfLinks at 40,
    ; nFileIndexHigh at 44, nFileIndexLow at 48.
    System::Call '*$1(i.r2, i, i, i, i, i, i, i.r4, i, i, i.r3, i.r5, i.r6)'
    StrCpy $BMAttrs $2
    StrCpy $BMLinks $3
    StrCpy $BMVolSerial $4
    StrCpy $BMFileIdHi $5
    StrCpy $BMFileIdLo $6
  ${Else}
    StrCpy $BMAttrs -1
    StrCpy $BMLinks -1
    StrCpy $BMVolSerial 0
    StrCpy $BMFileIdHi 0
    StrCpy $BMFileIdLo 0
  ${EndIf}
  System::Free $1
  Pop $6
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
!macroend
!insertmacro BuildMedHandleInfoFunction ""
!ifndef BUILDMED_MACHINE_FOLDERS_TEST
  !insertmacro BuildMedHandleInfoFunction "un."
!endif

; Stack in: a pointer to a SID. Out: its string form ("S-1-5-32-544"), or ""
; if it can't be converted.
Function BuildMedSidString
  Exch $0
  Push $1
  Push $2
  StrCpy $1 0
  System::Call 'advapi32::ConvertSidToStringSidW(p r0, *p .r1)i.r2'
  ${If} $2 <> 0
    System::Call 'kernel32::lstrcpynW(w .r0, p r1, i ${NSIS_MAX_STRLEN})'
    System::Call 'kernel32::LocalFree(p r1)'
  ${Else}
    StrCpy $0 ""
  ${EndIf}
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Stack in: a SID string. Out: 1 for a trusted principal (SYSTEM,
; Administrators, TrustedInstaller, and the tests' own user), else 0.
Function BuildMedIsTrustedSid
  Exch $0
  Push $1
  Push $0
  Push "${BM_SID_SYSTEM}"
  Call BuildMedExact
  Pop $1
  ${If} $1 <> 1
    Push $0
    Push "${BM_SID_ADMINS}"
    Call BuildMedExact
    Pop $1
  ${EndIf}
  ${If} $1 <> 1
    Push $0
    Push "${BM_SID_TRUSTED_INSTALLER}"
    Call BuildMedExact
    Pop $1
  ${EndIf}
  ${If} $1 <> 1
    StrLen $1 $BuildMedTestSid
    ${If} $1 > 0
      Push $0
      Push $BuildMedTestSid
      Call BuildMedExact
      Pop $1
    ${Else}
      StrCpy $1 0
    ${EndIf}
  ${EndIf}
  StrCpy $0 $1
  Pop $1
  Exch $0
FunctionEnd

; Stack in: a SID string. Out: 1 if a machine-wide folder may be owned by it
; (Administrators or SYSTEM, and the tests' own user), else 0.
Function BuildMedIsTrustedOwner
  Exch $0
  Push $1
  Push $0
  Push "${BM_SID_SYSTEM}"
  Call BuildMedExact
  Pop $1
  ${If} $1 <> 1
    Push $0
    Push "${BM_SID_ADMINS}"
    Call BuildMedExact
    Pop $1
  ${EndIf}
  ${If} $1 <> 1
    StrLen $1 $BuildMedTestSid
    ${If} $1 > 0
      Push $0
      Push $BuildMedTestSid
      Call BuildMedExact
      Pop $1
    ${Else}
      StrCpy $1 0
    ${EndIf}
  ${EndIf}
  StrCpy $0 $1
  Pop $1
  Exch $0
FunctionEnd

; Stack in: a handle. Out: its owner's SID string, or "" if it can't be read.
Function BuildMedOwnerOf
  Exch $0
  Push $1
  Push $2
  Push $3
  StrCpy $1 0
  StrCpy $3 0
  System::Call 'advapi32::GetSecurityInfo(p r0, i ${BM_SE_FILE_OBJECT}, i 1, *p .r1, p 0, p 0, p 0, *p .r3)i.r2'
  ${If} $2 = 0
  ${AndIf} $1 <> 0
    Push $1
    Call BuildMedSidString
    Pop $0
  ${Else}
    StrCpy $0 ""
  ${EndIf}
  ${If} $3 <> 0
    System::Call 'kernel32::LocalFree(p r3)'
  ${EndIf}
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

!macro BuildMedSddlFunctions un
; $R2 in and out: an SDDL string. Drops the DACL's "AI" and "AR" flags, which
; only record how the ACEs got there, and keeps "P" (protected). Everything
; else must match exactly.
Function ${un}BuildMedSddlNormalize
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  StrLen $1 $R2
  StrCpy $0 0
  ${DoWhile} $0 < $1
    StrCpy $2 $R2 2 $0
    ${IfThen} $2 S== "D:" ${|} ${ExitDo} ${|}
    IntOp $0 $0 + 1
  ${Loop}
  ${If} $0 < $1
    IntOp $0 $0 + 2
    StrCpy $2 $R2 $0 ; everything up to and including "D:"
    StrCpy $4 0
    ${DoWhile} $0 < $1
      StrCpy $3 $R2 1 $0
      ${IfThen} $3 S== "(" ${|} ${ExitDo} ${|}
      ${IfThen} $3 S== "P" ${|} StrCpy $4 1 ${|}
      IntOp $0 $0 + 1
    ${Loop}
    StrCpy $3 $R2 "" $0
    ${If} $4 = 1
      StrCpy $R2 "$2P$3"
    ${Else}
      StrCpy $R2 "$2$3"
    ${EndIf}
  ${EndIf}
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; Stack in: a handle, then the security information wanted (5: owner and
; DACL, 4: DACL only) on top. Out: its SDDL, normalized, "${BM_SDDL_TOO_LONG}"
; if the descriptor was readable but its SDDL is NSIS_MAX_STRLEN or longer,
; or "" if it can't be read.
Function ${un}BuildMedSddlOf
  Exch $0 ; information
  Exch
  Exch $1 ; handle
  Push $2
  Push $3
  Push $4
  Push $R2
  StrCpy $2 0
  System::Call 'advapi32::GetSecurityInfo(p r1, i ${BM_SE_FILE_OBJECT}, i r0, p 0, p 0, p 0, p 0, *p .r2)i.r3'
  StrCpy $R2 ""
  ${If} $3 = 0
    StrCpy $4 0
    System::Call 'advapi32::ConvertSecurityDescriptorToStringSecurityDescriptorW(p r2, i ${BM_SDDL_REVISION_1}, i r0, *p .r4, p 0)i.r3'
    ${If} $3 <> 0
      System::Call 'kernel32::lstrlenW(p r4)i.r3'
      ${If} $3 < ${NSIS_MAX_STRLEN}
        System::Call 'kernel32::lstrcpynW(w .R2, p r4, i ${NSIS_MAX_STRLEN})'
        Call ${un}BuildMedSddlNormalize
      ${Else}
        StrCpy $R2 "${BM_SDDL_TOO_LONG}"
      ${EndIf}
      System::Call 'kernel32::LocalFree(p r4)'
    ${EndIf}
  ${EndIf}
  ${If} $2 <> 0
    System::Call 'kernel32::LocalFree(p r2)'
  ${EndIf}
  StrCpy $0 $R2
  Pop $R2
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Stack in: SDDL. Out (top first): a security descriptor (free it with
; LocalFree), and its SDDL as Windows writes it, normalized. The descriptor is
; 0 if Windows rejects the SDDL or can't write it back as text.
Function ${un}BuildMedMakeSD
  Exch $0
  Push $1
  Push $2
  Push $3
  Push $R2
  StrCpy $1 0
  StrCpy $R2 ""
  System::Call 'advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(w r0, i ${BM_SDDL_REVISION_1}, *p .r1, p 0)i.r2'
  ${If} $2 <> 0
    StrCpy $3 0
    System::Call 'advapi32::ConvertSecurityDescriptorToStringSecurityDescriptorW(p r1, i ${BM_SDDL_REVISION_1}, i ${BM_SI_OWNER_DACL}, *p .r3, p 0)i.r2'
    ${If} $2 <> 0
      System::Call 'kernel32::lstrcpynW(w .R2, p r3, i ${NSIS_MAX_STRLEN})'
      System::Call 'kernel32::LocalFree(p r3)'
      Call ${un}BuildMedSddlNormalize
    ${EndIf}
    ; No usable SDDL to compare with: fail, never compare with "".
    ${If} $R2 == ""
      System::Call 'kernel32::LocalFree(p r1)'
      StrCpy $1 0
    ${EndIf}
  ${Else}
    StrCpy $1 0
  ${EndIf}
  StrCpy $0 $R2
  Pop $R2
  Pop $3
  Pop $2
  Exch $1
  Exch
  Exch $0
  Exch
FunctionEnd

; Stack in: SDDL (owner and DACL). Out: its canonical SDDL as Windows writes
; it, normalized, or "" if Windows rejects it.
Function ${un}BuildMedCanonicalSddl
  Call ${un}BuildMedMakeSD
  Exch $0 ; descriptor
  Exch
  Exch $1 ; canonical SDDL
  ${If} $0 <> 0
    System::Call 'kernel32::LocalFree(p r0)'
  ${Else}
    StrCpy $1 ""
  ${EndIf}
  StrCpy $0 $1
  Pop $1
  Exch $0
FunctionEnd

!macroend
!insertmacro BuildMedSddlFunctions ""
!ifndef BUILDMED_MACHINE_FOLDERS_TEST
  !insertmacro BuildMedSddlFunctions "un."
!endif

; Stack in: a pointer to a DACL (0 for a null DACL), the most an untrusted
; principal may have, then 1 to also check inherit-only ACEs (for subfolders
; setup doesn't rewrite) or 0 to skip them (for folders setup is about to
; rewrite) on top. Out: "" when every counted allow ACE gives an untrusted
; principal no more than allowed, or else the reason. Every allow ACE type
; counts (plain, object, callback and conditional), generic rights are mapped
; first, and deny ACEs are ignored (counting them could only make the check
; looser). An ACE type it doesn't know fails.
Function BuildMedCheckDacl
  Pop $BMCheckIO ; 1: also check INHERIT_ONLY_ACE
  Exch $0 ; allowed
  Exch
  Exch $1 ; DACL
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  Push $7
  Push $8
  Push $9
  ${If} $1 = 0
    StrCpy $0 "has no access list, so everyone has full control of it"
    Goto checkdacl_done
  ${EndIf}
  ; FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_GENERIC_EXECUTE, FILE_ALL_ACCESS
  System::Call '*(i 0x120089, i 0x120116, i 0x1200A0, i 0x1F01FF)p.r9'
  ; ACL: AclRevision, Sbz1, AclSize, AceCount.
  System::Call '*$1(&i1, &i1, &i2, &i2 .r2)'
  IntOp $2 $2 & 0xFFFF
  StrCpy $3 0
  ${DoWhile} $3 < $2
    StrCpy $4 0
    System::Call 'advapi32::GetAce(p r1, i r3, *p .r4)i.r5'
    ${If} $5 = 0
      StrCpy $0 "has an access entry setup can't read"
      Goto checkdacl_free
    ${EndIf}
    ; ACE_HEADER: AceType, AceFlags, AceSize; then the mask.
    System::Call '*$4(&i1 .r5, &i1 .r6, &i2, i .r7)'
    IntOp $5 $5 & 0xFF
    IntOp $6 $6 & 0xFF
    ${Select} $5
      ${Case4} 1 6 10 12
        ; Deny ACEs (plain, object, callback, callback object).
        IntOp $3 $3 + 1
        ${Continue}
      ${Case2} 0 9
        ; Allow and allow-callback (conditional): the SID follows the mask.
        StrCpy $8 8
      ${Case2} 5 11
        ; Object ACEs: flags, then the GUIDs those flags say are present.
        System::Call '*$4(i, i, i .r8)'
        StrCpy $5 12
        IntOp $6 $8 & 1
        ${IfThen} $6 <> 0 ${|} IntOp $5 $5 + 16 ${|}
        IntOp $6 $8 & 2
        ${IfThen} $6 <> 0 ${|} IntOp $5 $5 + 16 ${|}
        StrCpy $8 $5
        System::Call '*$4(&i1, &i1 .r6)'
        IntOp $6 $6 & 0xFF
      ${CaseElse}
        StrCpy $0 "has an access entry of a type setup doesn't know ($5)"
        Goto checkdacl_free
    ${EndSelect}
    ; INHERIT_ONLY_ACE: skipped when $BMCheckIO is 0.
    ${If} $BMCheckIO = 0
      IntOp $5 $6 & 0x08
      ${If} $5 <> 0
        IntOp $3 $3 + 1
        ${Continue}
      ${EndIf}
    ${EndIf}
    IntOp $8 $4 + $8
    Push $8
    Call BuildMedSidString
    Pop $8
    ${If} $8 == ""
      StrCpy $0 "has an access entry for an account setup can't identify"
      Goto checkdacl_free
    ${EndIf}
    Push $8
    Call BuildMedIsTrustedSid
    Pop $5
    ${If} $5 = 0
      System::Call 'advapi32::MapGenericMask(*i r7r7, p r9)'
      IntOp $5 $0 ~
      IntOp $5 $7 & $5
      ${If} $5 <> 0
        IntFmt $7 "0x%08X" $7
        StrCpy $0 "gives $8 more access ($7) than setup allows"
        Goto checkdacl_free
      ${EndIf}
    ${EndIf}
    IntOp $3 $3 + 1
  ${Loop}
  StrCpy $0 ""
  checkdacl_free:
  System::Free $9
  checkdacl_done:
  Pop $9
  Pop $8
  Pop $7
  Pop $6
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Stack in: a folder's handle and its path (for messages), path on top. Out:
; "" when it is a folder, not a reparse point, owned by a trusted owner, and
; its DACL passes BuildMedCheckDacl with $BMFAllow; else the reason, which
; names the folder.
Function BuildMedCheckExisting
  Exch $0 ; path
  Exch
  Exch $1 ; handle
  Push $2
  Push $3
  Push $4
  Push $1
  Call BuildMedHandleInfo
  ${If} $BMAttrs = -1
    StrCpy $0 "Setup can't read the attributes of $0."
    Goto existing_done
  ${EndIf}
  IntOp $2 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
  ${If} $2 <> 0
    StrCpy $0 "$0 is a link or junction. Setup stops so that it doesn't follow it."
    Goto existing_done
  ${EndIf}
  IntOp $2 $BMAttrs & ${BM_ATTR_DIRECTORY}
  ${If} $2 = 0
    StrCpy $0 "$0 is a file, not a folder."
    Goto existing_done
  ${EndIf}
  Push $1
  Call BuildMedOwnerOf
  Pop $2
  ${If} $2 == ""
    StrCpy $0 "Setup can't read the owner of $0."
    Goto existing_done
  ${EndIf}
  Push $2
  Call BuildMedIsTrustedOwner
  Pop $3
  ${If} $3 = 0
    StrCpy $0 "$0 is owned by $2, not by Administrators or SYSTEM. Someone may have created it before setup ran."
    Goto existing_unsafe
  ${EndIf}
  StrCpy $2 0
  StrCpy $3 0
  System::Call 'advapi32::GetSecurityInfo(p r1, i ${BM_SE_FILE_OBJECT}, i ${BM_SI_DACL}, p 0, p 0, *p .r2, p 0, *p .r3)i.r4'
  ${If} $4 <> 0
    StrCpy $0 "Setup can't read the permissions of $0 (error $4)."
    Goto existing_done
  ${EndIf}
  Push $2
  Push $BMFAllow
  Push 0
  Call BuildMedCheckDacl
  Pop $4
  System::Call 'kernel32::LocalFree(p r3)'
  ${If} $4 != ""
    StrCpy $0 "$0 $4. Setup stops rather than take it over."
    Goto existing_unsafe
  ${EndIf}
  StrCpy $0 ""
  Goto existing_done
  existing_unsafe:
  ; Only an existing folder with an unsafe owner or DACL needs this advice.
  StrCpy $0 "$0$\r$\n$\r$\nAn administrator must fix or delete that folder before setup can continue."
  existing_done:
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Creates or checks one machine-wide folder. In: $BMFParent (the parent's
; handle), $BMFName, $BMFPath (the full path, for messages), $BMFSD and
; $BMFWant (the descriptor and its normalized SDDL), $BMFAllow (see
; BuildMedCheckDacl). Out: $R1 "" and $BMNtHandle the folder's handle, kept
; open; or $R1 the reason and $BMNtHandle 0.
Function BuildMedMachineFolder
  Push $0
  Push $1
  StrCpy $R1 ""
  StrCpy $BMNtParent $BMFParent
  StrCpy $BMNtName $BMFName
  StrCpy $BMNtAccess ${BM_FOLDER_ACCESS}
  StrCpy $BMNtShare 7 ; no right that sharing checks, so share everything
  StrCpy $BMNtDisp ${BM_FILE_CREATE}
  IntOp $BMNtOpts ${BM_OPT_DIR_NOFOLLOW} | $BuildMedIntent
  StrCpy $BMNtSD $BMFSD
  Call BuildMedNtOpen
  StrCpy $BMNtSD 0
  ${If} $BMNtStatus = 0
    DetailPrint "Created $BMFPath"
  ${ElseIf} $BMNtStatus = ${BM_STATUS_OBJECT_NAME_COLLISION}
    StrCpy $BMNtDisp ${BM_FILE_OPEN}
    Call BuildMedNtOpen
    ${If} $BMNtStatus = ${BM_STATUS_NOT_A_DIRECTORY}
      StrCpy $R1 "$BMFPath is a file, not a folder."
      Goto folder_done
    ${ElseIf} $BMNtStatus <> 0
      Push $BMFPath
      Call BuildMedOpenError
      Pop $R1
      Goto folder_done
    ${EndIf}
    Push $BMNtHandle
    Push $BMFPath
    Call BuildMedCheckExisting
    Pop $R1
    ${If} $R1 != ""
      Goto folder_done
    ${EndIf}
  ${Else}
    IntFmt $0 "0x%08X" $BMNtStatus
    StrCpy $R1 "Setup can't create $BMFPath (status $0)."
    Goto folder_done
  ${EndIf}

  ; Compare with the table; rewrite through the handle only if it differs
  ; (including when the existing SDDL was too long to hold in an NSIS string).
  Push $BMNtHandle
  Push ${BM_SI_OWNER_DACL}
  Call BuildMedSddlOf
  Pop $0
  StrLen $1 $0
  ${If} $1 = 0
    StrCpy $R1 "Setup can't read the permissions of $BMFPath."
    Goto folder_done
  ${EndIf}
  Push $0
  Push $BMFWant
  Call BuildMedExact
  Pop $1
  ${If} $1 <> 1
    System::Call 'ntdll::NtSetSecurityObject(p $BMNtHandle, i ${BM_SI_OWNER_DACL}, p $BMFSD)i.r1'
    ${If} $1 <> 0
      IntFmt $1 "0x%08X" $1
      StrCpy $R1 "Setup can't set the permissions of $BMFPath (status $1)."
      Goto folder_done
    ${EndIf}
    IntOp $BuildMedRewrites $BuildMedRewrites + 1
    DetailPrint "Set the permissions of $BMFPath"
    Push $BMNtHandle
    Push ${BM_SI_OWNER_DACL}
    Call BuildMedSddlOf
    Pop $0
    Push $0
    Push $BMFWant
    Call BuildMedExact
    Pop $1
    ${If} $1 <> 1
      StrCpy $R1 "$BMFPath doesn't have the permissions setup gave it ($0)."
      Goto folder_done
    ${EndIf}
  ${EndIf}

  ; And it is still a plain folder.
  Push $BMNtHandle
  Call BuildMedHandleInfo
  IntOp $0 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
  IntOp $1 $BMAttrs & ${BM_ATTR_DIRECTORY}
  ${If} $BMAttrs = -1
  ${OrIf} $0 <> 0
  ${OrIf} $1 = 0
    StrCpy $R1 "$BMFPath isn't a plain folder."
  ${EndIf}

  folder_done:
  ${If} $R1 != ""
  ${AndIf} $BMNtHandle <> 0
    System::Call 'ntdll::NtClose(p $BMNtHandle)'
    StrCpy $BMNtHandle 0
  ${EndIf}
  Pop $1
  Pop $0
FunctionEnd

; Stack in: a path that NtCreateFile ($BMNtStatus) couldn't open. Out: the
; message for it.
!macro BuildMedOpenErrorFunction un
Function ${un}BuildMedOpenError
  Exch $0
  Push $1
  ${If} $BMNtStatus = ${BM_STATUS_SHARING_VIOLATION}
    StrCpy $0 "Setup can't open $0: another program has it open. Close it, or restart Windows, and run setup again."
  ${Else}
    IntFmt $1 "0x%08X" $BMNtStatus
    StrCpy $0 "Setup can't open $0 (status $1). If it is a link or junction, setup won't follow it."
  ${EndIf}
  Pop $1
  Exch $0
FunctionEnd
!macroend
!insertmacro BuildMedOpenErrorFunction ""
!ifndef BUILDMED_MACHINE_FOLDERS_TEST
  !insertmacro BuildMedOpenErrorFunction "un."
!endif

!macro BuildMedOpenPathFunction un
; $R0: a full path such as "C:\Program Files". Opens the volume root by name,
; then every component below it relative to its parent's handle, refusing a
; reparse point anywhere. Out: $R1 "" and $BMNtHandle the folder's handle; or
; $R1 the reason and $BMNtHandle 0.
Function ${un}BuildMedOpenPath
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  StrCpy $R1 ""
  StrCpy $2 0
  StrCpy $0 $R0 2 1
  Push $0
  Push ":\"
  Call ${un}BuildMedExact
  Pop $1
  ${If} $1 <> 1
    StrCpy $R1 "Setup can't use $R0: it isn't a full local path."
    Goto openpath_done
  ${EndIf}
  StrCpy $3 $R0 3 ; "C:\"
  StrCpy $BMNtParent 0
  StrCpy $BMNtName "\??\$3"
  StrCpy $BMNtAccess ${BM_TRAVERSE_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  IntOp $BMNtOpts ${BM_OPT_DIR} | $BuildMedIntent
  StrCpy $BMNtSD 0
  Call ${un}BuildMedNtOpen
  ${If} $BMNtStatus <> 0
    IntFmt $0 "0x%08X" $BMNtStatus
    StrCpy $R1 "Setup can't open $3 (status $0)."
    Goto openpath_done
  ${EndIf}
  StrCpy $2 $BMNtHandle
  StrCpy $3 $R0 2 ; the path so far, for messages
  StrCpy $4 $R0 "" 3 ; what is left
  ; Lengths, never $4 != "": NSIS's != takes a soft hyphen for nothing, and
  ; would stop before the last component.
  ${Do}
    StrLen $5 $4
    ${IfThen} $5 = 0 ${|} ${ExitDo} ${|}
    ; The next component, up to an exact backslash (ordinal).
    StrCpy $0 0
    ${DoWhile} $0 < $5
      StrCpy $1 $4 1 $0
      Push $1
      Push "\"
      Call ${un}BuildMedExact
      Pop $1
      ${IfThen} $1 = 1 ${|} ${ExitDo} ${|}
      IntOp $0 $0 + 1
    ${Loop}
    StrCpy $1 $4 $0
    IntOp $0 $0 + 1
    StrCpy $4 $4 "" $0
    StrLen $5 $1
    ${If} $5 = 0
      StrCpy $R1 "Setup can't use $R0: it isn't a plain path."
      Goto openpath_done
    ${EndIf}
    Push $1
    Push "."
    Call ${un}BuildMedExact
    Pop $0
    ${If} $0 <> 1
      Push $1
      Push ".."
      Call ${un}BuildMedExact
      Pop $0
    ${EndIf}
    ${If} $0 = 1
      StrCpy $R1 "Setup can't use $R0: it isn't a plain path."
      Goto openpath_done
    ${EndIf}
    StrCpy $3 "$3\$1"
    StrCpy $BMNtParent $2
    StrCpy $BMNtName $1
    IntOp $BMNtOpts ${BM_OPT_DIR_NOFOLLOW} | $BuildMedIntent
    Call ${un}BuildMedNtOpen
    System::Call 'ntdll::NtClose(p r2)'
    StrCpy $2 $BMNtHandle
    ${If} $BMNtStatus <> 0
      Push $3
      Call ${un}BuildMedOpenError
      Pop $R1
      Goto openpath_done
    ${EndIf}
    Push $2
    Call ${un}BuildMedHandleInfo
    IntOp $0 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
    ${If} $BMAttrs = -1
    ${OrIf} $0 <> 0
      StrCpy $R1 "$3 is a link or junction. Setup stops so that it doesn't follow it."
      Goto openpath_done
    ${EndIf}
  ${Loop}
  openpath_done:
  ${If} $R1 != ""
    ${If} $2 <> 0
      System::Call 'ntdll::NtClose(p r2)'
    ${EndIf}
    StrCpy $BMNtHandle 0
  ${Else}
    StrCpy $BMNtHandle $2
  ${EndIf}
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
!macroend
!insertmacro BuildMedOpenPathFunction ""
!ifndef BUILDMED_MACHINE_FOLDERS_TEST
  !insertmacro BuildMedOpenPathFunction "un."
!endif

; Visits every child of a folder, by handle, with no limit on how many there
; are. In: $BMLHandle (a folder handle) and $BMLCallback (from
; GetFunctionAddress). Retries briefly if opening the listing handle hits
; STATUS_SHARING_VIOLATION (a transient holder). For each child except exact
; "." and ".." (ordinal comparison, never NSIS's linguistic S==), it sets $R4
; to the name and $R5 to the attributes and calls the callback, which must
; keep every other register and may set $BMLStop to end the walk. Sets the
; error flag if the folder can't be listed.
Var BMLHandle
Var BMLCallback
Var BMLStop
Var BMLList
!macro BuildMedForEachChildFunction un
Function ${un}BuildMedForEachChild
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  StrCpy $BMLStop ""
  ClearErrors
  StrCpy $6 0  ; error
  ; A second handle to the same folder (an empty name relative to the
  ; first), just for listing: the folder handles carry no listing right.
  ; Retry briefly on STATUS_SHARING_VIOLATION for transient holders (AV,
  ; indexer, a hub finishing exit), then fail cleanly so setup never hangs.
  StrCpy $0 0
  ${Do}
    StrCpy $BMNtParent $BMLHandle
    StrCpy $BMNtName ""
    StrCpy $BMNtAccess ${BM_LIST_ACCESS}
    StrCpy $BMNtShare 7
    StrCpy $BMNtDisp ${BM_FILE_OPEN}
    IntOp $BMNtOpts ${BM_OPT_DIR_NOFOLLOW} | $BuildMedIntent
    StrCpy $BMNtSD 0
    Call ${un}BuildMedNtOpen
    ${IfThen} $BMNtStatus = 0 ${|} ${ExitDo} ${|}
    ${IfThen} $BMNtStatus <> ${BM_STATUS_SHARING_VIOLATION} ${|} ${ExitDo} ${|}
    ${IfThen} $0 >= ${BM_LIST_RETRIES} ${|} ${ExitDo} ${|}
    IntOp $0 $0 + 1
    Sleep ${BM_LIST_RETRY_MS}
  ${Loop}
  ${If} $BMNtStatus <> 0
    Pop $6
    Pop $5
    Pop $4
    Pop $3
    Pop $2
    Pop $1
    Pop $0
    SetErrors
    Return
  ${EndIf}
  StrCpy $BMLList $BMNtHandle
  System::Alloc ${BM_LISTING_SIZE}
  Pop $0
  StrCpy $1 15 ; FileFullDirectoryRestartInfo first, then FileFullDirectoryInfo
  ${Do}
    System::Call 'kernel32::GetFileInformationByHandleEx(p $BMLList, i r1, p r0, i ${BM_LISTING_SIZE})i.r2 ?e'
    Pop $3
    ${If} $2 = 0
      ${IfThen} $3 <> 18 ${|} StrCpy $6 1 ${|} ; ERROR_NO_MORE_FILES ends the walk
      ${ExitDo}
    ${EndIf}
    StrCpy $1 14
    StrCpy $2 $0
    ${Do}
      ; FILE_FULL_DIR_INFO: NextEntryOffset at 0, FileAttributes at 56,
      ; FileNameLength (bytes) at 60, FileName at 68.
      System::Call '*$2(i.r3, i, i, i, i, i, i, i, i, i, i, i, i, i, i.R5, i.r4)'
      IntOp $4 $4 / 2
      IntOp $5 $2 + 68
      IntOp $4 $4 + 1
      System::Call 'kernel32::lstrcpynW(w .R4, p r5, i r4)'
      Push $R4
      Push "."
      Call ${un}BuildMedExact
      Pop $5
      ${If} $5 <> 1
        Push $R4
        Push ".."
        Call ${un}BuildMedExact
        Pop $5
      ${EndIf}
      ${If} $5 = 0
        Call $BMLCallback
        ${IfThen} $BMLStop != "" ${|} ${ExitDo} ${|}
      ${EndIf}
      ${IfThen} $3 = 0 ${|} ${ExitDo} ${|}
      IntOp $2 $2 + $3
    ${Loop}
    ${IfThen} $BMLStop != "" ${|} ${ExitDo} ${|}
  ${Loop}
  System::Free $0
  System::Call 'ntdll::NtClose(p $BMLList)'
  ClearErrors
  ${IfThen} $6 = 1 ${|} SetErrors ${|}
  Pop $6
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
!macroend
!insertmacro BuildMedForEachChildFunction ""
!ifndef BUILDMED_MACHINE_FOLDERS_TEST
  !insertmacro BuildMedForEachChildFunction "un."
!endif

; BuildMedCheckChildren's state, and its callback.
Var BMCPath
Var BMCNames
Var BMCHandle
Function BuildMedCheckChild
  Push $0
  Push $1
  Push $BMCNames
  Push "*"
  Call BuildMedExact
  Pop $1
  ${If} $1 <> 1
    StrCpy $0 "|$R4|"
    System::Call 'kernel32::FindStringOrdinal(i 0, w "$BMCNames", i -1, w r0, i -1, i 1)i.r1'
    ${If} $1 < 0
      StrCpy $BMLStop "$BMCPath holds $R4, which setup didn't create. Setup stops; remove it and run setup again."
      Goto child_done
    ${EndIf}
  ${EndIf}
  StrCpy $BMNtParent $BMCHandle
  StrCpy $BMNtName $R4
  StrCpy $BMNtAccess ${BM_INSPECT_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  IntOp $BMNtOpts ${BM_OPT_ANY} | $BuildMedIntent
  StrCpy $BMNtSD 0
  Call BuildMedNtOpen
  ${If} $BMNtStatus <> 0
    IntFmt $0 "0x%08X" $BMNtStatus
    StrCpy $BMLStop "Setup can't check $BMCPath\$R4 (status $0)."
    Goto child_done
  ${EndIf}
  Push $BMNtHandle
  Call BuildMedHandleInfo
  Push $BMNtHandle
  Call BuildMedOwnerOf
  Pop $0
  System::Call 'ntdll::NtClose(p $BMNtHandle)'
  IntOp $1 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
  ${If} $BMAttrs = -1
  ${OrIf} $1 <> 0
    StrCpy $BMLStop "$BMCPath\$R4 is a link or junction. Setup stops; remove it and run setup again."
  ${ElseIf} $BMLinks <> 1
    StrCpy $BMLStop "$BMCPath\$R4 is a hard link ($BMLinks names). Setup stops; remove it and run setup again."
  ${Else}
    Push $0
    Call BuildMedIsTrustedOwner
    Pop $1
    ${If} $1 = 0
      StrCpy $BMLStop "$BMCPath\$R4 is owned by $0, not by Administrators or SYSTEM. Setup stops; remove it and run setup again."
    ${EndIf}
  ${EndIf}
  child_done:
  Pop $1
  Pop $0
FunctionEnd

; After setting permissions: every child of a protected folder must be
; expected, owned by Administrators or SYSTEM, not a reparse point and have a
; hard-link count of 1. Stack in: the folder's handle, its path, then the
; names allowed ("|index|locks|", compared ordinally without case as NTFS
; does, or "*" for any name) on top. Out: "" or the reason.
Function BuildMedCheckChildren
  Pop $BMCNames
  Pop $BMCPath
  Pop $BMCHandle
  Push $0
  StrCpy $BMLHandle $BMCHandle
  GetFunctionAddress $BMLCallback BuildMedCheckChild
  Call BuildMedForEachChild
  ${If} ${Errors}
    ; The status of the failed listing open, if that is what failed.
    ${If} $BMNtStatus <> 0
      Push $BMCPath
      Call BuildMedOpenError
      Pop $0
    ${Else}
      StrCpy $0 "Setup can't list $BMCPath."
    ${EndIf}
  ${Else}
    StrCpy $0 $BMLStop
  ${EndIf}
  Exch $0
FunctionEnd

; Checks the files in trust\ or the existing install tree, by handle:
; no reparse point, owner Administrators or SYSTEM, hard-link count of 1,
; and a DACL granting untrusted principals at most $BMTreeAllow. On
; subfolders, inherit-only ACEs count because new files inherit them.
Function BuildMedCheckTreeChild
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  StrCpy $BMNtParent $BMCHandle
  StrCpy $BMNtName $R4
  StrCpy $BMNtAccess ${BM_INSPECT_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  IntOp $BMNtOpts ${BM_OPT_ANY} | $BuildMedIntent
  StrCpy $BMNtSD 0
  Call BuildMedNtOpen
  ${If} $BMNtStatus <> 0
    Push "$BMCPath\$R4"
    Call BuildMedOpenError
    Pop $BMLStop
    Goto tree_child_done
  ${EndIf}
  StrCpy $0 $BMNtHandle
  Push $0
  Call BuildMedHandleInfo
  IntOp $1 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
  ${If} $BMAttrs = -1
  ${OrIf} $1 <> 0
    StrCpy $BMLStop "$BMCPath\$R4 is a link or junction. Setup stops; remove it and run setup again."
    Goto tree_child_close
  ${EndIf}
  ${If} $BMLinks <> 1
    StrCpy $BMLStop "$BMCPath\$R4 is a hard link ($BMLinks names). Setup stops; remove it and run setup again."
    Goto tree_child_close
  ${EndIf}
  Push $0
  Call BuildMedOwnerOf
  Pop $1
  ${If} $1 == ""
    StrCpy $BMLStop "Setup can't read the owner of $BMCPath\$R4."
    Goto tree_child_close
  ${EndIf}
  Push $1
  Call BuildMedIsTrustedOwner
  Pop $2
  ${If} $2 = 0
    StrCpy $BMLStop "$BMCPath\$R4 is owned by $1, not by Administrators or SYSTEM. Setup stops; remove it and run setup again."
    Goto tree_child_close
  ${EndIf}
  StrCpy $2 0
  StrCpy $3 0
  System::Call 'advapi32::GetSecurityInfo(p r0, i ${BM_SE_FILE_OBJECT}, i ${BM_SI_DACL}, p 0, p 0, *p .r2, p 0, *p .r3)i.r4'
  ${If} $4 <> 0
    StrCpy $BMLStop "Setup can't read the permissions of $BMCPath\$R4 (error $4)."
    Goto tree_child_close
  ${EndIf}
  IntOp $1 $BMAttrs & ${BM_ATTR_DIRECTORY}
  ${If} $1 <> 0
    StrCpy $4 1 ; subfolder: include inherit-only ACEs
  ${Else}
    StrCpy $4 0
  ${EndIf}
  Push $2
  Push $BMTreeAllow
  Push $4
  Call BuildMedCheckDacl
  Pop $4
  System::Call 'kernel32::LocalFree(p r3)'
  ${If} $4 != ""
    StrCpy $BMLStop "$BMCPath\$R4 $4. Setup stops rather than trust it."
    Goto tree_child_close
  ${EndIf}
  ; trust\ contains just the anchor and, during a write or after a
  ; crash, its temporary sibling. No subfolders or short-name aliases.
  ${If} $BMTreeAllow = ${BM_ALLOW_TRUST}
    Push $R4
    Push "anchor.json"
    Call BuildMedExact
    Pop $2
    Push $R4
    Push "anchor.tmp"
    Call BuildMedExact
    Pop $3
    IntOp $2 $2 | $3
    ${If} $2 = 0
    ${OrIf} $1 <> 0
      StrCpy $BMLStop "Unexpected item in $BMCPath: $R4. Setup stopped."
    ${EndIf}
    Goto tree_child_close
  ${EndIf}
  ; Recurse into install subfolders by handle.
  ${If} $1 <> 0
    ${If} $BMTreeDepth >= ${BM_MAX_TREE_DEPTH}
      StrCpy $BMLStop "$BMCPath\$R4 is nested too deeply for setup to check."
      Goto tree_child_close
    ${EndIf}
    Push $BMCHandle
    Push $BMCPath
    Push $BMTreeAllow
    Push $BMTreeDepth
    Push $BMLHandle
    Push $BMLCallback
    Push $BMLList
    Push $R4
    Push $R5
    StrCpy $BMCHandle $0
    StrCpy $BMCPath "$BMCPath\$R4"
    IntOp $BMTreeDepth $BMTreeDepth + 1
    Call BuildMedCheckTreeRun
    Pop $R5
    Pop $R4
    Pop $BMLList
    Pop $BMLCallback
    Pop $BMLHandle
    Pop $BMTreeDepth
    Pop $BMTreeAllow
    Pop $BMCPath
    Pop $BMCHandle
  ${EndIf}
  tree_child_close:
  System::Call 'ntdll::NtClose(p r0)'
  tree_child_done:
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

Function BuildMedCheckTreeRun
  Push $0
  StrCpy $BMLHandle $BMCHandle
  GetFunctionAddress $BMLCallback BuildMedCheckTreeChild
  Call BuildMedForEachChild
  ${If} ${Errors}
    ${If} $BMNtStatus <> 0
      Push $BMCPath
      Call BuildMedOpenError
      Pop $0
    ${Else}
      StrCpy $0 "Setup can't list $BMCPath."
    ${EndIf}
    StrCpy $BMLStop $0
  ${EndIf}
  Pop $0
FunctionEnd

; Stack in: folder handle, folder path, then allowed untrusted mask on top.
; Out: "" if the whole tree passes, else the reason.
Function BuildMedCheckTree
  Pop $BMTreeAllow
  Pop $BMCPath
  Pop $BMCHandle
  Push $0
  StrCpy $BMTreeDepth 0
  StrCpy $BMLStop ""
  Call BuildMedCheckTreeRun
  StrCpy $0 $BMLStop
  Exch $0
FunctionEnd

; Delete only the opened name, leaving other hard links and reparse targets
; intact. The first two arguments are System plug-in register names.
!macro BuildMedDeleteByHandle handle result error
  System::Call 'kernel32::SetFileInformationByHandle(p ${handle}, i ${BM_FILE_DISPOSITION_INFO_EX}, *i ${BM_DELETE_FLAGS}, i 4)i.${result} ?e'
  Pop ${error}
!macroend

; BuildMedCleanStore's callback: deletes one child if it must go.
Function BuildMedCleanChild
  Push $0
  Push $1
  Push $2
  Push $3
  StrCpy $BMNtParent $BMCHandle
  StrCpy $BMNtName $R4
  StrCpy $BMNtAccess ${BM_DELETE_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  IntOp $BMNtOpts ${BM_OPT_ANY} | $BuildMedIntent
  StrCpy $BMNtSD 0
  Call BuildMedNtOpen
  ${If} $BMNtStatus <> 0
    IntFmt $0 "0x%08X" $BMNtStatus
    StrCpy $BuildMedLeft "$BuildMedLeft$BMCPath\$R4 (status $0)$\n"
    DetailPrint "Couldn't remove $BMCPath\$R4 (status $0)"
    IntOp $BuildMedLeftCount $BuildMedLeftCount + 1
    Goto clean_child_done
  ${EndIf}
  StrCpy $0 $BMNtHandle
  Push $0
  Call BuildMedHandleInfo
  StrCpy $1 0 ; delete it?
  IntOp $2 $BMAttrs & ${BM_ATTR_DIRECTORY_OR_REPARSE} ; a reparse point or a folder
  ${If} $BMAttrs = -1
  ${OrIf} $2 <> 0
    StrCpy $1 1
  ${Else}
    Push $0
    Push ${BM_SI_DACL}
    Call BuildMedSddlOf
    Pop $2
    Push $2
    Push $BMWantFile
    Call BuildMedExact
    Pop $2
    ${IfThen} $2 <> 1 ${|} StrCpy $1 1 ${|}
  ${EndIf}
  ${If} $1 = 1
    !insertmacro BuildMedDeleteByHandle r0 r1 $3
    ${If} $1 = 0
      StrCpy $BuildMedLeft "$BuildMedLeft$BMCPath\$R4 (error $3)$\n"
      DetailPrint "Couldn't remove $BMCPath\$R4 (error $3)"
      IntOp $BuildMedLeftCount $BuildMedLeftCount + 1
    ${Else}
      DetailPrint "Removed $BMCPath\$R4"
    ${EndIf}
  ${EndIf}
  System::Call 'ntdll::NtClose(p r0)'
  clean_child_done:
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; Repairs state\index\ or state\locks\, whose contents are users' untrusted
; data: deletes, by handle, every reparse point, every subfolder and every
; file whose DACL isn't the one it inherits ($BMWantFile) or can't be read.
; What can't be deleted is added to $BuildMedLeft, and setup carries on.
; Stack in: the handle, then the path on top.
Function BuildMedCleanStore
  Pop $BMCPath
  Pop $BMCHandle
  StrCpy $BMLHandle $BMCHandle
  GetFunctionAddress $BMLCallback BuildMedCleanChild
  Call BuildMedForEachChild
  ${If} ${Errors}
    StrCpy $BuildMedLeft "$BuildMedLeft$BMCPath (can't be listed)$\n"
    DetailPrint "Couldn't list $BMCPath"
    IntOp $BuildMedLeftCount $BuildMedLeftCount + 1
  ${EndIf}
FunctionEnd

; Stack in: a privilege name, then its new attributes (2: enabled, 0: off) on
; top. Out: 0, or the Windows error (1300 when the token doesn't hold it).
Function BuildMedSetPrivilege
  Exch $0 ; attributes
  Exch
  Exch $1 ; name
  Push $2
  Push $3
  Push $4
  StrCpy $2 0
  System::Call 'advapi32::OpenProcessToken(p -1, i 0x28, *p .r2)i.r3 ?e'
  Pop $4
  ${If} $3 = 0
    ${IfThen} $4 = 0 ${|} StrCpy $4 1 ${|}
    StrCpy $0 $4
    Goto privilege_done
  ${EndIf}
  System::Call 'advapi32::LookupPrivilegeValueW(p 0, w r1, *l .r3)i.r4 ?e'
  Pop $1
  ${If} $4 = 0
    ${IfThen} $1 = 0 ${|} StrCpy $1 1 ${|}
    StrCpy $0 $1
    Goto privilege_close
  ${EndIf}
  System::Call '*(i 1, l r3, i r0)p.r4'
  System::Call 'advapi32::AdjustTokenPrivileges(p r2, i 0, p r4, i 0, p 0, p 0)i.r3 ?e'
  Pop $1
  System::Free $4
  ${If} $3 = 0
  ${AndIf} $1 = 0
    StrCpy $1 1
  ${EndIf}
  StrCpy $0 $1 ; the error, 0, or ERROR_NOT_ALL_ASSIGNED (1300)
  privilege_close:
  System::Call 'kernel32::CloseHandle(p r2)'
  privilege_done:
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Exch $0
FunctionEnd

; Enables SeBackupPrivilege, SeRestorePrivilege and SeTakeOwnershipPrivilege
; when running as setup ($BuildMedTestSid == ""), recording each enabled
; privilege in $BMPrivEnabled. Out: $0 = 0 on success or Windows error.
!macro BuildMedEnablePrivileges result
  StrCpy $BMPrivEnabled 0
  StrCpy ${result} 0
  ${If} $BuildMedTestSid == ""
    Push "SeBackupPrivilege"
    Push 2
    Call BuildMedSetPrivilege
    Pop ${result}
    ${If} ${result} = 0
      IntOp $BMPrivEnabled $BMPrivEnabled | 1
      Push "SeRestorePrivilege"
      Push 2
      Call BuildMedSetPrivilege
      Pop ${result}
    ${EndIf}
    ${If} ${result} = 0
      IntOp $BMPrivEnabled $BMPrivEnabled | 2
      Push "SeTakeOwnershipPrivilege"
      Push 2
      Call BuildMedSetPrivilege
      Pop ${result}
    ${EndIf}
    ${If} ${result} = 0
      IntOp $BMPrivEnabled $BMPrivEnabled | 4
      StrCpy $BuildMedIntent ${BM_FILE_OPEN_FOR_BACKUP_INTENT}
    ${EndIf}
  ${EndIf}
!macroend

; Disables every privilege that BuildMedEnablePrivileges enabled, checking
; every result. If any disable fails, logs it and sets $R1 when $R1 is empty.
Function BuildMedDisablePrivileges
  Push $0
  Push $1
  Push $2
  ; Bits 0, 1 and 2 follow the order in BuildMedEnablePrivileges.
  ${For} $0 0 2
    IntOp $2 $BMPrivEnabled & 1
    IntOp $BMPrivEnabled $BMPrivEnabled >> 1
    ${If} $2 <> 0
      ${If} $0 = 0
        StrCpy $1 "SeBackupPrivilege"
      ${ElseIf} $0 = 1
        StrCpy $1 "SeRestorePrivilege"
      ${Else}
        StrCpy $1 "SeTakeOwnershipPrivilege"
      ${EndIf}
      Push $1
      Push 0
      Call BuildMedSetPrivilege
      Pop $2
      ${If} $2 <> 0
        DetailPrint "Setup couldn't disable $1 (error $2)."
        ${If} $R1 == ""
          StrCpy $R1 "Setup couldn't disable $1 (error $2)."
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${Next}
  StrCpy $BuildMedIntent 0
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

!include "${__FILEDIR__}\stage-name.nsh"
!include "${__FILEDIR__}\setup-staging.nsh"

!ifdef BM_ANCHOR_EXE
  !include "${TAURIDIR}\windows\nsis\anchor.nsh"
!else ifndef BUILDMED_MACHINE_FOLDERS_TEST
  !error "BuildMed setup requires the machine trust helper"
!endif

; Builds or checks every machine-wide folder (see the top of this file). In:
; $BuildMedPF, $BuildMedPD, $BuildMedCleanState, $BuildMedAdmin and
; $BuildMedTestSid. Out: $R1 "" on success, or the reason setup must stop;
; $BuildMedRewrites and $BuildMedLeft. Leaves no handle open.
Function BuildMedSetUpMachineFolders
  Push $0
  Push $1
  Push $R0
  StrCpy $R1 ""
  StrCpy $BuildMedRewrites 0
  StrCpy $BuildMedLeft ""
  StrCpy $BuildMedLeftCount 0
  StrCpy $BMHPFRoot 0
  StrCpy $BMHPDRoot 0
  StrCpy $BMHPFBuildMed 0
  StrCpy $BMHLibrary 0
  StrCpy $BMHPDBuildMed 0
  StrCpy $BMHHub 0
  StrCpy $BMHState 0
  StrCpy $BMHIndex 0
  StrCpy $BMHLocks 0
  StrCpy $BMHTrust 0
  StrCpy $BMSDParent 0
  StrCpy $BMSDLibrary 0
  StrCpy $BMSDStore 0
  StrCpy $BMSDTrust 0
  StrCpy $BuildMedIntent 0

  ; The backup, restore and take-ownership privileges, as in "Reset
  ; permissions" step 2: they let setup open a folder whose DACL shuts
  ; Administrators out, and delete what users left in state\. The tests run
  ; unelevated, without them.
  !insertmacro BuildMedEnablePrivileges $0
  ${If} $0 <> 0
    StrCpy $R1 "Setup can't enable the backup, restore and take-ownership privileges (error $0)."
    Goto machine_done
  ${EndIf}

  ; The table (ADR 0004). No CREATOR OWNER entries anywhere.
  ; Registers, not user variables, before "D:": NSIS would read "$BuildMedAdminD".
  StrCpy $0 "O:$BuildMedAdmin"
  StrCpy $0 "$0D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$BuildMedAdmin)"
  Push "$0(A;OICI;0x1200a9;;;BU)"
  Call BuildMedMakeSD
  Pop $BMSDParent
  Pop $BMWantParent
  Push "$0(A;;0x1200ad;;;BU)(A;OICIIO;0x1301bf;;;BU)(A;OICIIO;0x1301bf;;;OW)"
  Call BuildMedMakeSD
  Pop $BMSDLibrary
  Pop $BMWantLibrary
  Push "$0(A;;0x1200ab;;;BU)(A;OIIO;0x1301bf;;;BU)(A;OIIO;0x1301bf;;;OW)"
  Call BuildMedMakeSD
  Pop $BMSDStore
  Pop $BMWantStore
  Push "$0(A;OICI;FR;;;BU)"
  Call BuildMedMakeSD
  Pop $BMSDTrust
  Pop $BMWantTrust
  ${If} $BMSDParent = 0
  ${OrIf} $BMSDLibrary = 0
  ${OrIf} $BMSDStore = 0
  ${OrIf} $BMSDTrust = 0
    StrCpy $R1 "Setup can't build the folders' permissions."
    Goto machine_done
  ${EndIf}
  ; The DACL a file created in index\ or locks\ inherits.
  StrCpy $BMWantFile "D:(A;ID;FA;;;SY)(A;ID;FA;;;$BuildMedAdmin)(A;ID;0x1301bf;;;BU)(A;ID;0x1301bf;;;OW)"
  StrCpy $0 "O:$BuildMedAdmin"
  Push "$0$BMWantFile"
  Call BuildMedMakeSD
  Pop $0
  Pop $BMWantFile
  ${If} $0 = 0
    StrCpy $R1 "Setup can't build the folders' permissions."
    Goto machine_done
  ${EndIf}
  System::Call 'kernel32::LocalFree(p r0)'
  ; Only the DACL part: BuildMedSddlOf reads files' DACLs alone. Find "D:"
  ; rather than measuring "O:$BuildMedAdmin", which Windows can shorten (e.g. LA).
  System::Call 'kernel32::FindStringOrdinal(i 0, w "$BMWantFile", i -1, w "D:", i -1, i 0)i.r0'
  ${If} $0 < 0
    StrCpy $R1 "Setup can't build the folders' permissions."
    Goto machine_done
  ${EndIf}
  StrCpy $BMWantFile $BMWantFile "" $0

  StrCpy $R0 $BuildMedPF
  Call BuildMedOpenPath
  ${IfThen} $R1 != "" ${|} Goto machine_done ${|}
  StrCpy $BMHPFRoot $BMNtHandle
  StrCpy $R0 $BuildMedPD
  Call BuildMedOpenPath
  ${IfThen} $R1 != "" ${|} Goto machine_done ${|}
  StrCpy $BMHPDRoot $BMNtHandle

  !macro BuildMedFolder parent name path sd want allow handle
    StrCpy $BMFParent ${parent}
    StrCpy $BMFName "${name}"
    StrCpy $BMFPath "${path}"
    StrCpy $BMFSD ${sd}
    StrCpy $BMFWant ${want}
    StrCpy $BMFAllow ${allow}
    Call BuildMedMachineFolder
    ${IfThen} $R1 != "" ${|} Goto machine_done ${|}
    StrCpy ${handle} $BMNtHandle
  !macroend
  !insertmacro BuildMedFolder $BMHPFRoot "BuildMed" "$BuildMedPF\BuildMed" $BMSDParent $BMWantParent ${BM_ALLOW_PARENT} $BMHPFBuildMed
  ; Guard against an NTFS short-name alias: if BuildMedPrepareInstallDir has
  ; already opened the install folder, make sure %ProgramFiles%\BuildMed isn't
  ; the same folder on disk before creating Library\ inside it.
  ${If} $BMInstIdValid = 1
    Push $BMHPFBuildMed
    Call BuildMedHandleInfo
    ${If} $BMAttrs = -1
      StrCpy $R1 "Setup can't identify $BuildMedPF\BuildMed."
      Goto machine_done
    ${EndIf}
    ${If} $BMVolSerial = $BMInstVol
    ${AndIf} $BMFileIdHi = $BMInstIdHi
    ${AndIf} $BMFileIdLo = $BMInstIdLo
      StrCpy $R1 "$BuildMedInstDir is the same folder as $BuildMedPF\BuildMed, which holds the BuildMed Library. Choose another folder."
      Goto machine_done
    ${EndIf}
  ${EndIf}
  !insertmacro BuildMedFolder $BMHPFBuildMed "Library" "$BuildMedPF\BuildMed\Library" $BMSDLibrary $BMWantLibrary ${BM_ALLOW_LIBRARY} $BMHLibrary
  !insertmacro BuildMedFolder $BMHPDRoot "BuildMed" "$BuildMedPD\BuildMed" $BMSDParent $BMWantParent ${BM_ALLOW_PARENT} $BMHPDBuildMed
  !insertmacro BuildMedFolder $BMHPDBuildMed "Hub" "$BuildMedPD\BuildMed\Hub" $BMSDParent $BMWantParent ${BM_ALLOW_PARENT} $BMHHub
  !insertmacro BuildMedFolder $BMHHub "state" "$BuildMedPD\BuildMed\Hub\state" $BMSDParent $BMWantParent ${BM_ALLOW_PARENT} $BMHState
  !insertmacro BuildMedFolder $BMHState "index" "$BuildMedPD\BuildMed\Hub\state\index" $BMSDStore $BMWantStore ${BM_ALLOW_STORE} $BMHIndex
  !insertmacro BuildMedFolder $BMHState "locks" "$BuildMedPD\BuildMed\Hub\state\locks" $BMSDStore $BMWantStore ${BM_ALLOW_STORE} $BMHLocks
  !insertmacro BuildMedFolder $BMHHub "trust" "$BuildMedPD\BuildMed\Hub\trust" $BMSDTrust $BMWantTrust ${BM_ALLOW_TRUST} $BMHTrust

  ; After setting permissions: the protected folders hold only what setup
  ; made, and nothing in them is a link or owned by a user. In trust\
  ; only the anchor and its temporary sibling may exist.
  !macro BuildMedChildren handle path names
    Push ${handle}
    Push "${path}"
    Push "${names}"
    Call BuildMedCheckChildren
    Pop $R1
    ${IfThen} $R1 != "" ${|} Goto machine_done ${|}
  !macroend
  !insertmacro BuildMedChildren $BMHPFBuildMed "$BuildMedPF\BuildMed" "|Library|"
  !insertmacro BuildMedChildren $BMHPDBuildMed "$BuildMedPD\BuildMed" "|Hub|"
  !insertmacro BuildMedChildren $BMHHub "$BuildMedPD\BuildMed\Hub" "|state|trust|"
  !insertmacro BuildMedChildren $BMHState "$BuildMedPD\BuildMed\Hub\state" "|index|locks|"
  Push $BMHTrust
  Push "$BuildMedPD\BuildMed\Hub\trust"
  Push ${BM_ALLOW_TRUST}
  Call BuildMedCheckTree
  Pop $R1
  ${IfThen} $R1 != "" ${|} Goto machine_done ${|}

  !ifdef BM_ANCHOR_EXE
    Call BuildMedRaiseAnchor
    ${IfThen} $R1 != "" ${|} Goto machine_done ${|}
  !endif

  ; Users' data in index\ and locks\: repaired only when no hub runs.
  ${If} $BuildMedCleanState = 1
    Push $BMHIndex
    Push "$BuildMedPD\BuildMed\Hub\state\index"
    Call BuildMedCleanStore
    Push $BMHLocks
    Push "$BuildMedPD\BuildMed\Hub\state\locks"
    Call BuildMedCleanStore
  ${Else}
    DetailPrint "BuildMed Hub is running, so setup left $BuildMedPD\BuildMed\Hub\state as it is."
  ${EndIf}

  machine_done:
  !macro BuildMedClose handle
    ${If} ${handle} <> 0
      System::Call 'ntdll::NtClose(p ${handle})'
      StrCpy ${handle} 0
    ${EndIf}
  !macroend
  !insertmacro BuildMedClose $BMHTrust
  !insertmacro BuildMedClose $BMHLocks
  !insertmacro BuildMedClose $BMHIndex
  !insertmacro BuildMedClose $BMHState
  !insertmacro BuildMedClose $BMHHub
  !insertmacro BuildMedClose $BMHPDBuildMed
  !insertmacro BuildMedClose $BMHLibrary
  !insertmacro BuildMedClose $BMHPFBuildMed
  !insertmacro BuildMedClose $BMHPDRoot
  !insertmacro BuildMedClose $BMHPFRoot
  !macro BuildMedFreeSD sd
    ${If} ${sd} <> 0
      System::Call 'kernel32::LocalFree(p ${sd})'
      StrCpy ${sd} 0
    ${EndIf}
  !macroend
  !insertmacro BuildMedFreeSD $BMSDParent
  !insertmacro BuildMedFreeSD $BMSDLibrary
  !insertmacro BuildMedFreeSD $BMSDStore
  !insertmacro BuildMedFreeSD $BMSDTrust
  ; Off again, even after a partial failure to turn them on, checking every
  ; disable result.
  Call BuildMedDisablePrivileges
  Pop $R0
  Pop $1
  Pop $0
FunctionEnd

; BuildMedPrepareInstallDir's tiny callback: notes whether a folder has any
; child at all and stops immediately.
Function BuildMedHasAnyChild
  StrCpy $BMChildCount 1
  StrCpy $BMLStop "has_child"
FunctionEnd

; Check one file relative to $BMNtParent. A missing $BMNtName is
; reported in $BMNtStatus so the caller can allow a missing uninstaller or notices.
; All other failures set $R1. Close the child before returning.
Function BuildMedCheckInstallFile
  Push $0
  StrCpy $BMNtAccess ${BM_INSPECT_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  IntOp $BMNtOpts ${BM_OPT_ANY} | $BuildMedIntent
  StrCpy $BMNtSD 0
  Call BuildMedNtOpen
  ${If} $BMNtStatus = 0
    Push $BMNtHandle
    Call BuildMedHandleInfo
    System::Call 'ntdll::NtClose(p $BMNtHandle)'
    IntOp $0 $BMAttrs & ${BM_ATTR_DIRECTORY_OR_REPARSE}
    ${If} $BMAttrs = -1
    ${OrIf} $0 <> 0
      StrCpy $R1 "$BuildMedInstDir\$BMNtName isn't a regular file. Choose another folder."
    ${EndIf}
  ${ElseIf} $BMNtStatus <> ${BM_STATUS_OBJECT_NAME_NOT_FOUND}
    Push "$BuildMedInstDir\$BMNtName"
    Call BuildMedOpenError
    Pop $R1
  ${EndIf}
  Pop $0
FunctionEnd

; Prepares and checks the install folder by handle (ADR 0004, "The install
; folder itself"), before any file is copied:
; - opens the parent from the volume root (refusing reparse points);
; - creates the install folder with its final SD (owner Administrators,
;   inheritance cut, Admins/SYSTEM Full, Users (OI)(CI)RX), or opens an
;   existing one and refuses unless it is a plain folder owned by Admins or
;   SYSTEM whose non-inherit-only untrusted ACEs grant at most RX, then
;   rewrites its SD through the handle with NtSetSecurityObject and verifies
;   the readback;
; - compares its volume serial and file ID against $BuildMedPF\BuildMed (if it
;   exists) to catch NTFS short-name aliases, and saves its identity for
;   BuildMedSetUpMachineFolders;
; - re-lists the folder by handle: a newly created folder must be empty; an
;   existing folder must be empty or hold a valid BuildMed Hub install whose
;   main exe, optional uninstaller and optional notices are regular files and whose whole tree
;   passes BuildMedCheckTree (owner, no reparse, link count 1, DACL <= RX,
;   including inherit-only ACEs on subfolders).
;
; In: $BuildMedInstDir, $BuildMedPF, $BuildMedAdmin, $BuildMedTestSid,
; $BuildMedMainExe. Out: $R1 "" on success or the reason;
; $BuildMedInstDirRewritten (0 or 1); $BMInstIdValid/$BMInstVol/$BMInstIdHi/$BMInstIdLo.
Function BuildMedPrepareInstallDir
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $R0
  StrCpy $R1 ""
  StrCpy $BuildMedInstDirRewritten 0
  StrCpy $BMInstIdValid 0
  StrCpy $BMInstVol 0
  StrCpy $BMInstIdHi 0
  StrCpy $BMInstIdLo 0
  StrCpy $BMSDParent 0
  StrCpy $BuildMedIntent 0
  StrCpy $2 0 ; parent handle
  StrCpy $3 0 ; install folder handle
  StrCpy $4 0 ; 1 when newly created

  !insertmacro BuildMedEnablePrivileges $0
  ${If} $0 <> 0
    StrCpy $R1 "Setup can't enable the backup, restore and take-ownership privileges (error $0)."
    Goto prep_done
  ${EndIf}

  ; Final descriptor for the install folder (same as parent: O:BA D:P Admins/SY
  ; Full, Users (OI)(CI)RX).
  StrCpy $0 "O:$BuildMedAdmin"
  StrCpy $0 "$0D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;$BuildMedAdmin)(A;OICI;0x1200a9;;;BU)"
  Push $0
  Call BuildMedMakeSD
  Pop $BMSDParent
  Pop $BMWantParent
  ${If} $BMSDParent = 0
    StrCpy $R1 "Setup can't build the install folder's permissions."
    Goto prep_done
  ${EndIf}

  ; Split $BuildMedInstDir on the last exact "\" into parent ($0) and leaf ($1).
  StrLen $5 "$BuildMedInstDir"
  IntOp $5 $5 - 1
  ${DoWhile} $5 >= 0
    StrCpy $0 "$BuildMedInstDir" 1 $5
    Push $0
    Push "\"
    Call BuildMedExact
    Pop $0
    ${IfThen} $0 = 1 ${|} ${ExitDo} ${|}
    IntOp $5 $5 - 1
  ${Loop}
  ${If} $5 < 2
    StrCpy $R1 "Setup can't use $BuildMedInstDir: it isn't a plain folder path."
    Goto prep_done
  ${EndIf}
  StrCpy $0 "$BuildMedInstDir" $5
  ${If} $5 = 2
    StrCpy $0 "$0\" ; drive root parent
  ${EndIf}
  IntOp $5 $5 + 1
  StrCpy $1 "$BuildMedInstDir" "" $5
  StrLen $5 $1
  ${If} $5 = 0
    StrCpy $R1 "Setup can't use $BuildMedInstDir: it isn't a plain folder path."
    Goto prep_done
  ${EndIf}
  Push $1
  Push "."
  Call BuildMedExact
  Pop $5
  ${If} $5 <> 1
    Push $1
    Push ".."
    Call BuildMedExact
    Pop $5
  ${EndIf}
  ${If} $5 = 1
    StrCpy $R1 "Setup can't use $BuildMedInstDir: it isn't a plain folder path."
    Goto prep_done
  ${EndIf}

  ; Open the parent from the volume root (refusing reparse points everywhere).
  StrCpy $R0 $0
  Call BuildMedOpenPath
  ${IfThen} $R1 != "" ${|} Goto prep_done ${|}
  StrCpy $2 $BMNtHandle

  ; Create the install folder with its final descriptor, or open it if it exists.
  StrCpy $BMNtParent $2
  StrCpy $BMNtName $1
  StrCpy $BMNtAccess ${BM_FOLDER_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_CREATE}
  IntOp $BMNtOpts ${BM_OPT_DIR_NOFOLLOW} | $BuildMedIntent
  StrCpy $BMNtSD $BMSDParent
  Call BuildMedNtOpen
  StrCpy $BMNtSD 0
  ${If} $BMNtStatus = 0
    StrCpy $3 $BMNtHandle
    StrCpy $4 1
    DetailPrint "Created $BuildMedInstDir"
  ${ElseIf} $BMNtStatus = ${BM_STATUS_OBJECT_NAME_COLLISION}
    StrCpy $BMNtDisp ${BM_FILE_OPEN}
    Call BuildMedNtOpen
    ${If} $BMNtStatus = ${BM_STATUS_NOT_A_DIRECTORY}
      StrCpy $R1 "$BuildMedInstDir is a file, not a folder."
      Goto prep_done
    ${ElseIf} $BMNtStatus <> 0
      Push $BuildMedInstDir
      Call BuildMedOpenError
      Pop $R1
      Goto prep_done
    ${EndIf}
    StrCpy $3 $BMNtHandle
    StrCpy $BMFAllow ${BM_ALLOW_PARENT}
    Push $3
    Push $BuildMedInstDir
    Call BuildMedCheckExisting
    Pop $R1
    ${IfThen} $R1 != "" ${|} Goto prep_done ${|}
  ${Else}
    IntFmt $0 "0x%08X" $BMNtStatus
    StrCpy $R1 "Setup can't create $BuildMedInstDir (status $0)."
    Goto prep_done
  ${EndIf}
  System::Call 'ntdll::NtClose(p r2)'
  StrCpy $2 0

  ; Compare with the final descriptor; rewrite through the handle if it differs
  ; (including a very long existing DACL) and verify the readback.
  Push $3
  Push ${BM_SI_OWNER_DACL}
  Call BuildMedSddlOf
  Pop $0
  StrLen $5 $0
  ${If} $5 = 0
    StrCpy $R1 "Setup can't read the permissions of $BuildMedInstDir."
    Goto prep_done
  ${EndIf}
  Push $0
  Push $BMWantParent
  Call BuildMedExact
  Pop $5
  ${If} $5 <> 1
    System::Call 'ntdll::NtSetSecurityObject(p r3, i ${BM_SI_OWNER_DACL}, p $BMSDParent)i.r5'
    ${If} $5 <> 0
      IntFmt $5 "0x%08X" $5
      StrCpy $R1 "Setup can't set the permissions of $BuildMedInstDir (status $5)."
      Goto prep_done
    ${EndIf}
    StrCpy $BuildMedInstDirRewritten 1
    DetailPrint "Set the permissions of $BuildMedInstDir"
    Push $3
    Push ${BM_SI_OWNER_DACL}
    Call BuildMedSddlOf
    Pop $0
    Push $0
    Push $BMWantParent
    Call BuildMedExact
    Pop $5
    ${If} $5 <> 1
      StrCpy $R1 "$BuildMedInstDir doesn't have the permissions setup gave it ($0)."
      Goto prep_done
    ${EndIf}
  ${EndIf}

  ; Confirm it is still a plain folder and record its volume + file ID.
  Push $3
  Call BuildMedHandleInfo
  IntOp $0 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
  IntOp $5 $BMAttrs & ${BM_ATTR_DIRECTORY}
  ${If} $BMAttrs = -1
  ${OrIf} $0 <> 0
  ${OrIf} $5 = 0
    StrCpy $R1 "$BuildMedInstDir isn't a plain folder."
    Goto prep_done
  ${EndIf}
  StrCpy $BMInstVol $BMVolSerial
  StrCpy $BMInstIdHi $BMFileIdHi
  StrCpy $BMInstIdLo $BMFileIdLo
  StrCpy $BMInstIdValid 1

  ; Guard against an NTFS short-name alias of %ProgramFiles%\BuildMed: open
  ; $BuildMedPF\BuildMed by handle if it exists and compare volume + file ID.
  StrLen $5 $BuildMedPF
  ${If} $5 > 0
    StrCpy $R0 $BuildMedPF
    Call BuildMedOpenPath
    ${If} $R1 != ""
      Goto prep_done
    ${EndIf}
    StrCpy $2 $BMNtHandle
    StrCpy $BMNtParent $2
    StrCpy $BMNtName "BuildMed"
    StrCpy $BMNtAccess ${BM_TRAVERSE_ACCESS}
    StrCpy $BMNtShare 7
    StrCpy $BMNtDisp ${BM_FILE_OPEN}
    IntOp $BMNtOpts ${BM_OPT_ANY} | $BuildMedIntent
    StrCpy $BMNtSD 0
    Call BuildMedNtOpen
    System::Call 'ntdll::NtClose(p r2)'
    StrCpy $2 0
    ${If} $BMNtStatus = 0
      StrCpy $5 $BMNtHandle
      Push $5
      Call BuildMedHandleInfo
      System::Call 'ntdll::NtClose(p r5)'
      ${If} $BMAttrs = -1
        StrCpy $R1 "Setup can't identify $BuildMedPF\BuildMed."
        Goto prep_done
      ${EndIf}
      ${If} $BMVolSerial = $BMInstVol
      ${AndIf} $BMFileIdHi = $BMInstIdHi
      ${AndIf} $BMFileIdLo = $BMInstIdLo
        StrCpy $R1 "$BuildMedInstDir is the same folder as $BuildMedPF\BuildMed, which holds the BuildMed Library. Choose another folder."
        Goto prep_done
      ${EndIf}
    ${ElseIf} $BMNtStatus <> ${BM_STATUS_OBJECT_NAME_NOT_FOUND}
    ${AndIf} $BMNtStatus <> ${BM_STATUS_OBJECT_PATH_NOT_FOUND}
      Push "$BuildMedPF\BuildMed"
      Call BuildMedOpenError
      Pop $R1
      Goto prep_done
    ${EndIf}
  ${EndIf}

  ; A failed first install can leave a stage without a main executable.
  ; Clean it only after verifying the install folder, before testing emptiness.
  ${If} $4 = 0
    StrCpy $BMLHandle $3
    Call BuildMedCleanStages
    StrCpy $R1 $BMStageError
    ${IfThen} $R1 != "" ${|} Goto prep_done ${|}
  ${EndIf}

  ; Re-list the install folder by handle: a new folder must be empty; an
  ; existing folder must be empty or a valid BuildMed Hub install checked
  ; recursively.
  StrCpy $BMChildCount 0
  StrCpy $BMLHandle $3
  GetFunctionAddress $BMLCallback BuildMedHasAnyChild
  Call BuildMedForEachChild
  ${If} ${Errors}
    ${If} $BMNtStatus <> 0
      Push $BuildMedInstDir
      Call BuildMedOpenError
      Pop $R1
    ${Else}
      StrCpy $R1 "Setup can't list $BuildMedInstDir."
    ${EndIf}
    Goto prep_done
  ${EndIf}

  ${If} $4 = 1
    ${If} $BMChildCount <> 0
      StrCpy $R1 "$BuildMedInstDir isn't empty. Choose another folder."
      Goto prep_done
    ${EndIf}
  ${ElseIf} $BMChildCount <> 0
    ; Existing non-empty folder: must hold the main exe as a regular file,
    ; regular files for any existing uninstaller and notices, and pass BuildMedCheckTree.
    StrCpy $BMNtParent $3
    StrCpy $BMNtName $BuildMedMainExe
    Call BuildMedCheckInstallFile
    ${If} $BMNtStatus = ${BM_STATUS_OBJECT_NAME_NOT_FOUND}
      StrCpy $R1 "$BuildMedInstDir already has other files in it. Choose an empty folder or a new one."
    ${EndIf}
    ${IfThen} $R1 != "" ${|} Goto prep_done ${|}

    StrCpy $BMNtName "uninstall.exe"
    Call BuildMedCheckInstallFile
    ${IfThen} $R1 != "" ${|} Goto prep_done ${|}

    StrCpy $BMNtName "THIRD-PARTY-NOTICES.txt"
    Call BuildMedCheckInstallFile
    ${IfThen} $R1 != "" ${|} Goto prep_done ${|}

    Push $3
    Push $BuildMedInstDir
    Push ${BM_ALLOW_PARENT}
    Call BuildMedCheckTree
    Pop $R1
    ${IfThen} $R1 != "" ${|} Goto prep_done ${|}
  ${EndIf}

  prep_done:
  ${If} $3 <> 0
    System::Call 'ntdll::NtClose(p r3)'
  ${EndIf}
  ${If} $2 <> 0
    System::Call 'ntdll::NtClose(p r2)'
  ${EndIf}
  ${If} $BMSDParent <> 0
    System::Call 'kernel32::LocalFree(p $BMSDParent)'
    StrCpy $BMSDParent 0
  ${EndIf}
  ${If} $R1 != ""
    StrCpy $BMInstIdValid 0
  ${EndIf}
  Call BuildMedDisablePrivileges
  Pop $R0
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; Stack in: the hub's exe. Stack out: 0 when Restart Manager finds no process
; using it in any session, else 1 (also when it can't tell).
Function BuildMedHubRunning
  Exch $R0
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  StrCpy $4 1
  !insertmacro RestartManager_StartSession $2
  ${If} $2 != ""
    !insertmacro RestartManager_RegisterFile $2 $R0
    ${If} $0 = 0
      System::Call 'RSTRTMGR::RmGetList(i r2, *i .r1, *i .r3, p 0, *i .r0) i .r0'
      ${IfThen} $0 = 0 ${|} StrCpy $4 0 ${|}
    ${EndIf}
    !insertmacro RestartManager_EndSession $2
  ${EndIf}
  StrCpy $R0 $4
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
  Exch $R0
FunctionEnd

; Recursive handle-based removal of trust\ from Hub\ down, with no reparse
; following. Instantiated for "" (unit tests) and "un." (uninstaller).
Var BMRHandle
Var BMRPath
Var BMRDepth
Var BMRErrors
Var BMRLastErr
!macro BuildMedRemoveTrustFunctions un
Function ${un}BuildMedRemoveChild
  Push $0
  Push $1
  Push $2
  Push $3
  StrCpy $BMNtParent $BMRHandle
  StrCpy $BMNtName $R4
  StrCpy $BMNtAccess ${BM_DELETE_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  StrCpy $BMNtOpts ${BM_OPT_ANY}
  StrCpy $BMNtSD 0
  Call ${un}BuildMedNtOpen
  ${If} $BMNtStatus <> 0
    IntOp $BMRErrors $BMRErrors + 1
    IntFmt $0 "0x%08X" $BMNtStatus
    StrCpy $BMRLastErr "$BMRPath\$R4 (status $0)"
    Goto rm_child_done
  ${EndIf}
  StrCpy $0 $BMNtHandle
  Push $0
  Call ${un}BuildMedHandleInfo
  ; Recurse into real subfolders only; never follow a reparse point (the
  ; disposition below deletes the link itself and leaves its target untouched).
  IntOp $1 $BMAttrs & ${BM_ATTR_DIRECTORY}
  IntOp $2 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
  ${If} $BMAttrs <> -1
  ${AndIf} $1 <> 0
  ${AndIf} $2 = 0
    ${If} $BMRDepth >= ${BM_MAX_TREE_DEPTH}
      IntOp $BMRErrors $BMRErrors + 1
      StrCpy $BMRLastErr "$BMRPath\$R4 (nested too deeply)"
      Goto rm_child_close
    ${Else}
      Push $BMRHandle
      Push $BMRPath
      Push $BMRDepth
      Push $BMLHandle
      Push $BMLCallback
      Push $BMLList
      Push $R4
      Push $R5
      StrCpy $BMRHandle $0
      StrCpy $BMRPath "$BMRPath\$R4"
      IntOp $BMRDepth $BMRDepth + 1
      Call ${un}BuildMedRemoveDirContents
      Pop $R5
      Pop $R4
      Pop $BMLList
      Pop $BMLCallback
      Pop $BMLHandle
      Pop $BMRDepth
      Pop $BMRPath
      Pop $BMRHandle
    ${EndIf}
  ${EndIf}
  !insertmacro BuildMedDeleteByHandle r0 r1 $3
  ${If} $1 = 0
    IntOp $BMRErrors $BMRErrors + 1
    StrCpy $BMRLastErr "$BMRPath\$R4 (error $3)"
  ${EndIf}
  rm_child_close:
  System::Call 'ntdll::NtClose(p r0)'
  rm_child_done:
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

Function ${un}BuildMedRemoveDirContents
  StrCpy $BMLHandle $BMRHandle
  GetFunctionAddress $BMLCallback ${un}BuildMedRemoveChild
  Call ${un}BuildMedForEachChild
  ${If} ${Errors}
    IntOp $BMRErrors $BMRErrors + 1
    StrCpy $BMRLastErr "$BMRPath (can't be listed)"
  ${EndIf}
FunctionEnd

; $R0: ProgramData root path. Removes $R0\BuildMed\Hub\trust recursively by
; handle from Hub\ down, refusing any reparse point on the way and never
; following a reparse point inside trust\. Out: $R1 "" if removed or already
; absent, else a "Left in place: ..." message.
Function ${un}BuildMedRemoveTrustAt
  Push $0
  Push $1
  Push $R0
  StrCpy $R1 ""
  StrCpy $BuildMedIntent 0
  StrCpy $0 "$R0\BuildMed\Hub\trust"
  StrCpy $R0 "$R0\BuildMed\Hub"
  Call ${un}BuildMedOpenPath
  ${If} $R1 != ""
    ; Nothing there (never installed, or already gone) is fine. Told by the
    ; failed open's status, never by looking the path up again by name.
    ${If} $BMNtStatus = ${BM_STATUS_OBJECT_NAME_NOT_FOUND}
    ${OrIf} $BMNtStatus = ${BM_STATUS_OBJECT_PATH_NOT_FOUND}
      StrCpy $R1 ""
      Goto trust_at_done
    ${EndIf}
    StrCpy $R1 "Left in place: $0. $R1"
    Goto trust_at_done
  ${EndIf}
  StrCpy $1 $BMNtHandle
  StrCpy $BMNtParent $1
  StrCpy $BMNtName "trust"
  StrCpy $BMNtAccess ${BM_DELETE_ACCESS}
  StrCpy $BMNtShare 7
  StrCpy $BMNtDisp ${BM_FILE_OPEN}
  StrCpy $BMNtOpts ${BM_OPT_DIR_NOFOLLOW}
  StrCpy $BMNtSD 0
  Call ${un}BuildMedNtOpen
  System::Call 'ntdll::NtClose(p r1)'
  ${If} $BMNtStatus = ${BM_STATUS_OBJECT_NAME_NOT_FOUND}
    Goto trust_at_done
  ${ElseIf} $BMNtStatus <> 0
    Push $0
    Call ${un}BuildMedOpenError
    Pop $R1
    StrCpy $R1 "Left in place: $0. $R1"
    Goto trust_at_done
  ${EndIf}
  StrCpy $1 $BMNtHandle
  Push $1
  Call ${un}BuildMedHandleInfo
  IntOp $R1 $BMAttrs & ${BM_ATTR_REPARSE_POINT}
  ${If} $BMAttrs = -1
  ${OrIf} $R1 <> 0
    StrCpy $R1 "Left in place: $0, because it is a link or junction."
  ${Else}
    StrCpy $BMRHandle $1
    StrCpy $BMRPath $0
    StrCpy $BMRDepth 0
    StrCpy $BMRErrors 0
    StrCpy $BMRLastErr ""
    Call ${un}BuildMedRemoveDirContents
    ; Remove trust\ itself through its own handle.
    !insertmacro BuildMedDeleteByHandle r1 R0 $R1
    ${If} $R0 = 0
      ${If} $BMRErrors > 0
        StrCpy $R0 "Left in place: $0 (error $R1; couldn't remove $BMRLastErr)."
      ${Else}
        StrCpy $R0 "Left in place: $0 (error $R1)."
      ${EndIf}
    ${Else}
      StrCpy $R0 ""
    ${EndIf}
    StrCpy $R1 $R0
  ${EndIf}
  System::Call 'ntdll::NtClose(p r1)'
  trust_at_done:
  Pop $R0
  Pop $1
  Pop $0
FunctionEnd
!macroend
!ifdef BUILDMED_MACHINE_FOLDERS_TEST
  !insertmacro BuildMedRemoveTrustFunctions ""
!else
  !insertmacro BuildMedRemoveTrustFunctions "un."
!endif

; Setup's and the uninstaller's own parts. The tests define
; BUILDMED_MACHINE_FOLDERS_TEST and set the inputs themselves.
!ifndef BUILDMED_MACHINE_FOLDERS_TEST

; Stack out: %ProgramData%, from SHGetKnownFolderPath (FOLDERID_ProgramData),
; or "" if Windows can't say.
!macro BuildMedProgramDataFunction un
Function ${un}BuildMedProgramData
  Push $0
  Push $1
  Push $2
  StrCpy $1 0
  System::Call 'shell32::SHGetKnownFolderPath(g "{62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}", i 0, p 0, *p .r1)i.r2'
  StrCpy $0 ""
  ${If} $2 = 0
    System::Call 'kernel32::lstrcpynW(w .r0, p r1, i ${NSIS_MAX_STRLEN})'
  ${EndIf}
  ${If} $1 <> 0
    System::Call 'ole32::CoTaskMemFree(p r1)'
  ${EndIf}
  Pop $2
  Pop $1
  Exch $0
FunctionEnd
!macroend
!insertmacro BuildMedProgramDataFunction ""
!insertmacro BuildMedProgramDataFunction "un."

; From `Section Install`, before SetOutPath or copying any file: creates or
; checks the install folder by handle (reparse points, owner, DACL rewrite,
; short-name check against %ProgramFiles%\BuildMed, and recursive content
; check for an existing install). Stops setup if that fails (without
; relaunching the hub, since $INSTDIR itself didn't pass verification).
Function BuildMedCheckInstallDirByHandle
  Push $R1
  Push $R4
  Push $R5
  StrCpy $BuildMedInstDir $INSTDIR
  StrCpy $BuildMedPF $PROGRAMFILES64
  StrCpy $BuildMedAdmin "BA"
  StrCpy $BuildMedTestSid ""
  StrCpy $BuildMedMainExe "${MAINBINARYNAME}.exe"
  Call BuildMedPrepareInstallDir
  ${If} $R1 != ""
    DetailPrint "$R1"
    ${If} ${Silent}
      !insertmacro WriteErrorToConsole "$R1$\n"
    ${Else}
      MessageBox MB_ICONSTOP "$R1" /SD IDOK
    ${EndIf}
    Abort "Setup couldn't check $INSTDIR."
  ${EndIf}
  Pop $R5
  Pop $R4
  Pop $R1
FunctionEnd

; Relaunches the intact old hub unelevated when BuildMedMachineFolders aborts
; in update mode ($UpdateMode = 1), forwarding /ARGS if present.
Function BuildMedRelaunchOldHub
  ${If} $UpdateMode = 1
    Push $R0
    Push $R1
    StrCpy $R0 "$INSTDIR\${MAINBINARYNAME}.exe"
    ClearErrors
    ${GetOptions} $InstallerArgs "/ARGS" $R1
    ${If} ${Errors}
      StrCpy $R1 ""
    ${EndIf}
    Call BuildMedRunHubOrSay
    Pop $R1
    Pop $R0
  ${EndIf}
FunctionEnd

; Setup's entry point, from `Section Install` (after
; BuildMedCheckInstallDirByHandle has verified $INSTDIR): sets the roots,
; checks whether a hub runs anywhere, builds the machine-wide folders, and
; stops setup if that fails. On abort in update mode, relaunches the old
; (already verified, untouched) hub unelevated so the player isn't left
; without one.
Function BuildMedMachineFolders
  Push $R0
  Push $R1
  Push $R4
  Push $R5
  StrCpy $BuildMedAdmin "BA"
  StrCpy $BuildMedTestSid ""
  StrCpy $BuildMedPF $PROGRAMFILES64
  Call BuildMedProgramData
  Pop $BuildMedPD
  ${If} $BuildMedPD == ""
    StrCpy $R1 "Setup can't find the ProgramData folder."
  ${Else}
    Push "$INSTDIR\${MAINBINARYNAME}.exe"
    Call BuildMedHubRunning
    Pop $BuildMedCleanState
    IntOp $BuildMedCleanState 1 - $BuildMedCleanState
    Call BuildMedSetUpMachineFolders
  ${EndIf}
  ${If} $BuildMedLeftCount > 0
    DetailPrint "Setup left $BuildMedLeftCount item(s) in BuildMed Hub's state folder; they are listed above."
    ${If} ${Silent}
      !insertmacro WriteErrorToConsole "Setup left $BuildMedLeftCount item(s) in $BuildMedPD\BuildMed\Hub\state.$\n"
    ${EndIf}
  ${EndIf}
  ${If} $R1 != ""
    DetailPrint "$R1"
    ${If} ${Silent}
      !insertmacro WriteErrorToConsole "$R1$\n"
    ${Else}
      MessageBox MB_ICONSTOP "$R1" /SD IDOK
    ${EndIf}
    Call BuildMedRelaunchOldHub
    Abort "Setup couldn't prepare BuildMed's folders."
  ${EndIf}
  Pop $R5
  Pop $R4
  Pop $R1
  Pop $R0
FunctionEnd

; The uninstaller's part (not in update mode): trust\ only, which users can't
; write, removed recursively by handle from Hub\ down with no reparse
; following. state\, the Library and the parents stay with the products until
; "Also remove installed BuildMed products" exists (#23).
Function un.BuildMedRemoveTrust
  Push $R0
  Push $R1
  Call un.BuildMedProgramData
  Pop $R0
  ${If} $R0 == ""
    DetailPrint "Left in place: BuildMed Hub's trust folder (setup can't find ProgramData)."
  ${Else}
    Call un.BuildMedRemoveTrustAt
    ${If} $R1 != ""
      DetailPrint "$R1"
    ${EndIf}
  ${EndIf}
  Pop $R1
  Pop $R0
FunctionEnd
!endif
