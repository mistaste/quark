; Windows 11 x64 per-user development installer.
; Production signature/clean-VM gates are separate; the compile fixture cannot run.
Unicode true
RequestExecutionLevel user
Name "Quark"
InstallDir "$LOCALAPPDATA\Programs\Quark"
!ifndef QUARK_PAYLOAD
  !error "Verified Quark payload path required"
!endif
!ifndef QUARK_OUTPUT
  !error "Explicit output directory required"
!endif
!ifdef BUILD_FIXTURE
  OutFile "${QUARK_OUTPUT}\Quark-0.1.0-windows-x64-fixture.exe"
!else
  OutFile "${QUARK_OUTPUT}\Quark-0.1.0-windows-x64-dev.exe"
!endif
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show
!include "LogicLib.nsh"
!include "x64.nsh"
!include "Sections.nsh"
!include "TransactionPolicy.nsh"
!define PRODUCT_KEY "Software\Osyris\Quark"
!define ARP_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Osyris.Quark.1"
!define PROG_ID "Osyris.Quark.Zip.1"
!define PROG_KEY "Software\Classes\${PROG_ID}"
!define ZIP_ALTERNATES "Software\Classes\.zip\OpenWithProgids"
!define OPEN_COMMAND '"$INSTDIR\Quark.exe" --open "%1"'
!define UNINSTALL_COMMAND '"$INSTDIR\Uninstall.exe"'

Var DirOwned
Var ProductOwned
Var ArpOwned
Var ProgOwned
Var AlternateTouched
Var ShortcutOwned
Var ShortcutFingerprint
Var CleanupError
Var CleanupNotice
Var RollbackDone
Var Committed

Page components
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

; Check plain directory; fail if missing, inaccessible, or a reparse point.
!macro RequirePlainDir Path Failure
  System::Call 'kernel32::GetFileAttributesW(w "${Path}") i.r0'
  IntCmp $0 -1 ${Failure} 0 0
  IntOp $1 $0 & 0x410
  IntCmp $1 0x10 0 ${Failure} ${Failure}
!macroend

; Atomically require a newly created key, never take ownership of an existing key.
!macro AcquireKey Key Owned Failure
  System::Call 'advapi32::RegCreateKeyExW(p 0x80000001, w "${Key}", i 0, p 0, i 0, i 0x2011f, p 0, *p .r1, *i .r2) i.r3'
  StrCmp $3 0 0 ${Failure}
  System::Call 'advapi32::RegCloseKey(p r1)'
  StrCmp $2 1 0 ${Failure}
  StrCpy ${Owned} 1
!macroend

; Every write checks its own result, not only the last operation in a batch.
!macro WriteString Key Name Value Failure
  ClearErrors
  WriteRegStr HKCU "${Key}" "${Name}" ${Value}
  IfErrors ${Failure}
!macroend
!macro WriteDword Key Name Value Failure
  ClearErrors
  WriteRegDWORD HKCU "${Key}" "${Name}" ${Value}
  IfErrors ${Failure}
!macroend

Section "Quark application (required)" SecMain
  SectionIn RO
  Call ValidateInstallTargets
  ; Acquire install directory with a single Win32 create; an existing target
  ; is never treated as ours. Programs is shared and never removed.
  System::Call 'kernel32::CreateDirectoryW(w "$LOCALAPPDATA\Programs",p 0)i.r0 ?e'
  Pop $2
  StrCmp $0 1 programs_ready
  StrCmp $2 183 programs_ready failed
  programs_ready:
  !insertmacro RequirePlainDir "$LOCALAPPDATA\Programs" failed
  System::Call 'kernel32::CreateDirectoryW(w "$INSTDIR",p 0)i.r0'
  StrCmp $0 1 0 failed
  StrCpy $DirOwned 1
  !insertmacro RequirePlainDir "$INSTDIR" failed
  ; Preserve recovery metadata early, so a controlled failure can be retried.
  !insertmacro AcquireKey "${PRODUCT_KEY}" $ProductOwned failed
  !insertmacro WriteString "${PRODUCT_KEY}" "InstallPath" '"$INSTDIR"' failed
  !insertmacro WriteDword "${PRODUCT_KEY}" "OpenWithRegistered" 0 failed
  SetOverwrite off
  ClearErrors
  SetOutPath "$INSTDIR"
  IfErrors failed
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  IfErrors failed
  ClearErrors
  File /oname=Quark.exe "${QUARK_PAYLOAD}"
  IfErrors failed
  ; Stage the small shortcut inside the owned directory, fingerprint it, then
  ; move it with no replacement into the user's Start menu.
  ClearErrors
  CreateShortcut "$INSTDIR\shortcut.pending.lnk" "$INSTDIR\Quark.exe"
  IfErrors failed
  Push "$INSTDIR\shortcut.pending.lnk"
  Call ShortcutFingerprint
  Pop $ShortcutFingerprint
  StrCmp $ShortcutFingerprint "" failed
  System::Call 'kernel32::MoveFileExW(w "$INSTDIR\shortcut.pending.lnk",w "$SMPROGRAMS\Osyris Quark.lnk",i 0)i.r0'
  StrCmp $0 1 0 failed
  StrCpy $ShortcutOwned 1
  !insertmacro WriteString "${PRODUCT_KEY}" "ShortcutFingerprint" '"$ShortcutFingerprint"' failed
  !insertmacro AcquireKey "${ARP_KEY}" $ArpOwned failed
  !insertmacro WriteString "${ARP_KEY}" "DisplayName" '"Quark"' failed
  !insertmacro WriteString "${ARP_KEY}" "DisplayVersion" '"0.1.0"' failed
  !insertmacro WriteString "${ARP_KEY}" "DisplayIcon" '"$INSTDIR\Quark.exe"' failed
  ClearErrors
  WriteRegStr HKCU "${ARP_KEY}" "UninstallString" '${UNINSTALL_COMMAND}'
  IfErrors failed
  !insertmacro WriteDword "${ARP_KEY}" "NoModify" 1 failed
  !insertmacro WriteDword "${ARP_KEY}" "NoRepair" 1 failed
  Goto done
  failed:
    Call FailInstall
  done:
SectionEnd

Section /o "Show Quark in Open with for ZIP archives" SecOpenWith
  !insertmacro AcquireKey "${PROG_KEY}" $ProgOwned openwith_failed
  ; Marker before the first association write allows recovery of partial values.
  !insertmacro WriteDword "${PRODUCT_KEY}" "OpenWithRegistered" 1 openwith_failed
  !insertmacro WriteString "${PROG_KEY}" "" '"Quark ZIP archive"' openwith_failed
  !insertmacro WriteString "${PROG_KEY}\DefaultIcon" "" '"$INSTDIR\Quark.exe,0"' openwith_failed
  ClearErrors
  WriteRegStr HKCU "${PROG_KEY}\shell\open\command" "" '${OPEN_COMMAND}'
  IfErrors openwith_failed
  Call CheckAlternateMissing
  Pop $0
  StrCmp $0 1 0 openwith_failed
  StrCpy $AlternateTouched 1
  !insertmacro WriteString "${ZIP_ALTERNATES}" "${PROG_ID}" '""' openwith_failed
  Goto openwith_done
  openwith_failed:
    Call FailInstall
  openwith_done:
SectionEnd

Section "-Finalize"
  StrCpy $Committed 1
  ${If} $AlternateTouched == 1
    System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  ${EndIf}
SectionEnd

Function .onInit
 !ifdef BUILD_FIXTURE
   MessageBox MB_ICONSTOP "Synthetic compile fixture. This installer cannot be run."
   Abort
 !endif
  SetShellVarContext current
  SetRegView 64
  StrCpy $DirOwned 0
  StrCpy $ProductOwned 0
  StrCpy $ArpOwned 0
  StrCpy $ProgOwned 0
  StrCpy $AlternateTouched 0
  StrCpy $ShortcutOwned 0
  StrCpy $ShortcutFingerprint ""
  StrCpy $CleanupError 0
  StrCpy $CleanupNotice 0
  StrCpy $RollbackDone 0
  StrCpy $Committed 0
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Quark currently requires Windows 11 x64."
    Abort
  ${EndIf}
  ReadRegStr $0 HKLM "Software\Microsoft\Windows NT\CurrentVersion" "CurrentBuildNumber"
  IntCmp $0 22000 supported unsupported supported
  unsupported:
    MessageBox MB_ICONSTOP "Quark currently requires Windows 11."
    Abort
  supported:
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\Quark"
FunctionEnd

Function RequireMissingKey
  Pop $0
  System::Call 'advapi32::RegOpenKeyExW(p 0x80000001, w r0, i 0, i 0x20119, *p .r1) i.r2'
  StrCmp $2 2 ok
  StrCmp $2 3 ok
  StrCmp $2 0 0 failed
  System::Call 'advapi32::RegCloseKey(p r1)'
  failed:
    MessageBox MB_ICONSTOP "A Quark registry key already exists or cannot be safely checked."
    Abort
  ok:
FunctionEnd

; Return 1 only when own alternate name is absent, even for non-string types.
Function CheckAlternateMissing
  System::Call 'advapi32::RegOpenKeyExW(p 0x80000001, w "${ZIP_ALTERNATES}", i 0, i 0x20119, *p .r1) i.r2'
  StrCmp $2 2 clear
  StrCmp $2 3 clear
  StrCmp $2 0 0 blocked
  System::Call 'advapi32::RegQueryValueExW(p r1,w "${PROG_ID}",p 0,p 0,p 0,*i .r3)i.r2'
  System::Call 'advapi32::RegCloseKey(p r1)'
  StrCmp $2 2 clear
  blocked:
    Push 0
    Return
  clear:
    Push 1
FunctionEnd

Function ValidateInstallTargets
  IfFileExists "$INSTDIR" blocked
  IfFileExists "$INSTDIR\*.*" blocked
  IfFileExists "$SMPROGRAMS\Osyris Quark.lnk" blocked
  !insertmacro RequirePlainDir "$LOCALAPPDATA" blocked
  System::Call 'kernel32::GetFileAttributesW(w "$LOCALAPPDATA\Programs") i.r0 ?e'
  Pop $2
  IntCmp $0 -1 programs_error
  IntOp $1 $0 & 0x410
  IntCmp $1 0x10 optional_absent blocked blocked
  programs_error:
  StrCmp $2 2 optional_absent
  StrCmp $2 3 optional_absent blocked
  optional_absent:
  Push "${PRODUCT_KEY}"
  Call RequireMissingKey
  Push "${ARP_KEY}"
  Call RequireMissingKey
  SectionGetFlags ${SecOpenWith} $0
  IntOp $0 $0 & ${SF_SELECTED}
  IntCmp $0 0 clear
  Push "${PROG_KEY}"
  Call RequireMissingKey
  Call CheckAlternateMissing
  Pop $0
  StrCmp $0 1 clear
  blocked:
    MessageBox MB_ICONSTOP "Install destination, shortcut or association is occupied or cannot be safely checked. No overwrite attempted."
    Abort
  clear:
FunctionEnd

!insertmacro DefineShortcutFingerprint ""
!insertmacro DefineShortcutFingerprint "un."

; Compare exact expected value before removing it. Missing is already clean;
; changed values are preserved as a notice. Errors deleting own data are fatal
; to cleanup so the recovery executable/metadata are retained where possible.
!macro DeleteString Key Name Expected
  ClearErrors
  ReadRegStr $0 HKCU "${Key}" "${Name}"
  ${IfNot} ${Errors}
    ${If} $0 == ${Expected}
      ClearErrors
      DeleteRegValue HKCU "${Key}" "${Name}"
      ${If} ${Errors}
        StrCpy $CleanupError 1
      ${EndIf}
    ${Else}
      StrCpy $CleanupNotice 1
    ${EndIf}
  ${EndIf}
!macroend
!macro DeleteDword Key Name Expected
  ClearErrors
  ReadRegDWORD $0 HKCU "${Key}" "${Name}"
  ${IfNot} ${Errors}
    ${If} $0 == ${Expected}
      ClearErrors
      DeleteRegValue HKCU "${Key}" "${Name}"
      ${If} ${Errors}
        StrCpy $CleanupError 1
      ${EndIf}
    ${Else}
      StrCpy $CleanupNotice 1
    ${EndIf}
  ${EndIf}
!macroend
!macro DeleteFile Path
  System::Call 'kernel32::GetFileAttributesW(w "${Path}") i.r0 ?e'
  Pop $2
  ${If} $0 == -1
    ${If} $2 != 2
    ${AndIf} $2 != 3
      StrCpy $CleanupError 1
    ${EndIf}
  ${Else}
    ; A directory or reparse point at an expected file is not ours.
    IntOp $1 $0 & 0x410
    ${If} $1 != 0
      StrCpy $CleanupError 1
    ${Else}
      ClearErrors
      Delete "${Path}"
      ${If} ${Errors}
        StrCpy $CleanupError 1
      ${Else}
        System::Call 'kernel32::GetFileAttributesW(w "${Path}") i.r0 ?e'
        Pop $2
        ${If} $0 != -1
          StrCpy $CleanupError 1
        ${ElseIf} $2 != 2
        ${AndIf} $2 != 3
          StrCpy $CleanupError 1
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro DefineCleanupFunctions Prefix
Function ${Prefix}CleanupAssociation
  ; If a present command no longer points to Quark, preserve the registration.
  ClearErrors
  ReadRegStr $0 HKCU "${PROG_KEY}\shell\open\command" ""
  ${IfNot} ${Errors}
    ${If} $0 != '${OPEN_COMMAND}'
      StrCpy $CleanupNotice 1
      Return
    ${EndIf}
  ${EndIf}
  ${If} $AlternateTouched == 1
    !insertmacro DeleteString "${ZIP_ALTERNATES}" "${PROG_ID}" '""'
  ${EndIf}
  ${If} $ProgOwned == 1
    ClearErrors
    ReadRegStr $0 HKCU "${PROG_KEY}\shell\open\command" ""
    ${IfNot} ${Errors}
      ${If} $0 == '${OPEN_COMMAND}'
        ClearErrors
        DeleteRegValue HKCU "${PROG_KEY}\shell\open\command" ""
        ${If} ${Errors}
          StrCpy $CleanupError 1
        ${EndIf}
      ${Else}
        StrCpy $CleanupNotice 1
      ${EndIf}
    ${EndIf}
    !insertmacro DeleteString "${PROG_KEY}\DefaultIcon" "" '"$INSTDIR\Quark.exe,0"'
    !insertmacro DeleteString "${PROG_KEY}" "" '"Quark ZIP archive"'
    DeleteRegKey /ifempty HKCU "${PROG_KEY}\shell\open\command"
    DeleteRegKey /ifempty HKCU "${PROG_KEY}\shell\open"
    DeleteRegKey /ifempty HKCU "${PROG_KEY}\shell"
    DeleteRegKey /ifempty HKCU "${PROG_KEY}\DefaultIcon"
    DeleteRegKey /ifempty HKCU "${PROG_KEY}"
  ${EndIf}
  System::Call 'shell32::SHChangeNotify(i 0x08000000,i 0,p 0,p 0)'
FunctionEnd

Function ${Prefix}CleanupShortcut
  System::Call 'kernel32::GetFileAttributesW(w "$SMPROGRAMS\Osyris Quark.lnk") i.r0 ?e'
  Pop $2
  ${If} $0 == -1
    ${If} $2 != 2
    ${AndIf} $2 != 3
      StrCpy $CleanupError 1
    ${EndIf}
    Return
  ${EndIf}
  IntOp $1 $0 & 0x410
  ${If} $1 != 0
    StrCpy $CleanupError 1
    Return
  ${EndIf}
  Push "$SMPROGRAMS\Osyris Quark.lnk"
  Call ${Prefix}ShortcutFingerprint
  Pop $0
  ${If} $0 == ""
    StrCpy $CleanupError 1
  ${ElseIf} $0 != $ShortcutFingerprint
    StrCpy $CleanupNotice 1
  ${Else}
    !insertmacro DeleteFile "$SMPROGRAMS\Osyris Quark.lnk"
  ${EndIf}
FunctionEnd

Function ${Prefix}CleanupPayload
  !insertmacro RequirePlainDir "$LOCALAPPDATA" payload_blocked
  !insertmacro RequirePlainDir "$LOCALAPPDATA\Programs" payload_blocked
  !insertmacro RequirePlainDir "$INSTDIR" payload_blocked
  !insertmacro DeleteFile "$INSTDIR\shortcut.pending.lnk"
  !insertmacro DeleteFile "$INSTDIR\Quark.exe"
  Return
  payload_blocked:
    StrCpy $CleanupError 1
FunctionEnd

Function ${Prefix}CleanupRecovery
  ; First remove nonessential ARP values, retaining DisplayName/UninstallString
  ; and product install path until the owned uninstaller executable is removed.
  ${If} $ArpOwned == 1
    !insertmacro DeleteString "${ARP_KEY}" "DisplayVersion" '"0.1.0"'
    !insertmacro DeleteString "${ARP_KEY}" "DisplayIcon" '"$INSTDIR\Quark.exe"'
    !insertmacro DeleteDword "${ARP_KEY}" "NoModify" 1
    !insertmacro DeleteDword "${ARP_KEY}" "NoRepair" 1
  ${EndIf}
  ${If} $CleanupError == 1
    Return
  ${EndIf}
  ${If} $DirOwned == 1
    !insertmacro RequirePlainDir "$LOCALAPPDATA" recovery_blocked
    !insertmacro RequirePlainDir "$LOCALAPPDATA\Programs" recovery_blocked
    !insertmacro RequirePlainDir "$INSTDIR" recovery_blocked
    !insertmacro DeleteFile "$INSTDIR\Uninstall.exe"
  ${EndIf}
  ${If} $CleanupError == 1
    Return
  ${EndIf}
  ${If} $ArpOwned == 1
    !insertmacro DeleteString "${ARP_KEY}" "DisplayName" '"Quark"'
    ClearErrors
    ReadRegStr $0 HKCU "${ARP_KEY}" "UninstallString"
    ${IfNot} ${Errors}
      ${If} $0 == '${UNINSTALL_COMMAND}'
        ClearErrors
        DeleteRegValue HKCU "${ARP_KEY}" "UninstallString"
        ${If} ${Errors}
          StrCpy $CleanupError 1
        ${EndIf}
      ${Else}
        StrCpy $CleanupNotice 1
      ${EndIf}
    ${EndIf}
    DeleteRegKey /ifempty HKCU "${ARP_KEY}"
  ${EndIf}
  ${If} $ProductOwned == 1
    !insertmacro DeleteString "${PRODUCT_KEY}" "ShortcutFingerprint" '"$ShortcutFingerprint"'
    ; The registration flag is product-private and accepts either initial value.
    ClearErrors
    ReadRegDWORD $0 HKCU "${PRODUCT_KEY}" "OpenWithRegistered"
    ${IfNot} ${Errors}
      ${If} $0 == 0
      ${OrIf} $0 == 1
        ClearErrors
        DeleteRegValue HKCU "${PRODUCT_KEY}" "OpenWithRegistered"
        ${If} ${Errors}
          StrCpy $CleanupError 1
        ${EndIf}
      ${Else}
        StrCpy $CleanupNotice 1
      ${EndIf}
    ${EndIf}
    !insertmacro DeleteString "${PRODUCT_KEY}" "InstallPath" '"$INSTDIR"'
    DeleteRegKey /ifempty HKCU "${PRODUCT_KEY}"
  ${EndIf}
  Return
  recovery_blocked:
    StrCpy $CleanupError 1
FunctionEnd

Function ${Prefix}FinishDirectory
  !insertmacro RequirePlainDir "$INSTDIR" directory_blocked
  RMDir "$INSTDIR"
  IfFileExists "$INSTDIR\*.*" directory_preserved
  IfFileExists "$INSTDIR" directory_preserved
  Return
  directory_preserved:
    StrCpy $CleanupNotice 1
    Return
  directory_blocked:
    StrCpy $CleanupError 1
FunctionEnd
!macroend

!insertmacro DefineCleanupFunctions ""
!insertmacro DefineCleanupFunctions "un."

Function RollbackInstall
  ${If} $Committed == 1
    Return
  ${EndIf}
  ${If} $RollbackDone == 1
    Return
  ${EndIf}
  StrCpy $RollbackDone 1
  !insertmacro QuarkRollbackSteps ""
FunctionEnd

Function FailInstall
  Call RollbackInstall
  SetErrorLevel 1
  ${If} $CleanupError == 1
    MessageBox MB_ICONSTOP "Installation failed; rollback could not finish. Recovery metadata/uninstaller retained where possible. Residual location: $INSTDIR"
  ${ElseIf} $CleanupNotice == 1
    MessageBox MB_ICONEXCLAMATION "Installation failed; own changes rolled back, unfamiliar or edited data preserved at $INSTDIR or in the user's registry."
  ${Else}
    MessageBox MB_ICONSTOP "Installation failed; rollback completed."
  ${EndIf}
  Abort
FunctionEnd

Function .onInstFailed
  Call RollbackInstall
FunctionEnd

Function .onUserAbort
  Call RollbackInstall
  ${If} $CleanupError == 1
    MessageBox MB_ICONEXCLAMATION "Cancellation left some recovery data at $INSTDIR."
  ${EndIf}
FunctionEnd

Function un.onInit
  SetShellVarContext current
  SetRegView 64
  StrCmp $INSTDIR "$LOCALAPPDATA\Programs\Quark" 0 blocked
  ReadRegStr $0 HKCU "${PRODUCT_KEY}" "InstallPath"
  StrCmp $0 $INSTDIR 0 blocked
  !insertmacro RequirePlainDir "$LOCALAPPDATA" blocked
  !insertmacro RequirePlainDir "$LOCALAPPDATA\Programs" blocked
  !insertmacro RequirePlainDir "$INSTDIR" blocked
  StrCpy $DirOwned 1
  StrCpy $ProductOwned 1
  StrCpy $ArpOwned 1
  StrCpy $ProgOwned 0
  StrCpy $AlternateTouched 0
  StrCpy $ShortcutOwned 0
  StrCpy $CleanupError 0
  StrCpy $CleanupNotice 0
  ReadRegStr $ShortcutFingerprint HKCU "${PRODUCT_KEY}" "ShortcutFingerprint"
  ${If} $ShortcutFingerprint != ""
    StrCpy $ShortcutOwned 1
  ${EndIf}
  ClearErrors
  ReadRegDWORD $0 HKCU "${PRODUCT_KEY}" "OpenWithRegistered"
  ${IfNot} ${Errors}
    ${If} $0 == 1
      StrCpy $ProgOwned 1
      StrCpy $AlternateTouched 1
    ${ElseIf} $0 != 0
      Goto blocked
    ${EndIf}
  ${EndIf}
  Return
  blocked:
    MessageBox MB_ICONSTOP "The Quark installation location or ownership record could not be verified. No files removed."
    Abort
FunctionEnd

Section "Uninstall"
  !insertmacro QuarkRollbackSteps "un."
  ${If} $CleanupError == 1
    SetErrorLevel 1
    MessageBox MB_ICONSTOP "Uninstallation could not finish. Close Quark and retry; recovery metadata/uninstaller retained where possible. Residual location: $INSTDIR"
    Abort
  ${ElseIf} $CleanupNotice == 1
    MessageBox MB_ICONINFORMATION "Uninstallation preserved unrelated or edited data. No shared ZIP association or archive was removed."
  ${EndIf}
SectionEnd
