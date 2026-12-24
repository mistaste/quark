; Shared control flow for rollback and its registry-free executable fixture.
!macro QuarkRollbackSteps Prefix
  ${If} $ProgOwned == 1
    Call ${Prefix}CleanupAssociation
  ${ElseIf} $AlternateTouched == 1
    Call ${Prefix}CleanupAssociation
  ${EndIf}
  ${If} $ShortcutOwned == 1
    Call ${Prefix}CleanupShortcut
  ${EndIf}
  ${If} $DirOwned == 1
    Call ${Prefix}CleanupPayload
  ${EndIf}
  ; If any earlier cleanup failed, preserve recovery keys and uninstaller.
  ${If} $CleanupError == 0
    Call ${Prefix}CleanupRecovery
  ${EndIf}
  ${If} $CleanupError == 0
    ${If} $DirOwned == 1
      Call ${Prefix}FinishDirectory
    ${EndIf}
  ${EndIf}
!macroend

; Stack in: path to a small shortcut. Stack out: size:CRC32 or empty on error.
; Bounded reads, no path interpretation and no side effects.
!macro DefineShortcutFingerprint Prefix
Function ${Prefix}ShortcutFingerprint
  Exch $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  Push $7
  ClearErrors
  FileOpen $1 "$0" r
  IfErrors fingerprint_fail
  ClearErrors
  FileSeek $1 0 END $2
  IfErrors fingerprint_close_fail
  IntCmp $2 0 fingerprint_close_fail fingerprint_close_fail 0
  IntCmp $2 1048576 0 0 fingerprint_close_fail
  FileSeek $1 0 SET
  IfErrors fingerprint_close_fail
  StrCpy $3 -1
  StrCpy $4 0
  fingerprint_next:
    IntCmp $4 $2 fingerprint_success 0 fingerprint_close_fail
    ClearErrors
    FileReadByte $1 $5
    IfErrors fingerprint_close_fail
    IntOp $3 $3 ^ $5
    StrCpy $6 0
    fingerprint_bit:
      IntOp $7 $3 & 1
      IntOp $3 $3 >> 1
      IntOp $3 $3 & 0x7fffffff
      ${If} $7 == 1
        IntOp $3 $3 ^ 0xedb88320
      ${EndIf}
      IntOp $6 $6 + 1
      IntCmp $6 8 0 fingerprint_bit fingerprint_close_fail
    IntOp $4 $4 + 1
    Goto fingerprint_next
  fingerprint_success:
    FileClose $1
    IntOp $3 $3 ^ -1
    StrCpy $0 "$2:$3"
    Goto fingerprint_return
  fingerprint_close_fail:
    FileClose $1
  fingerprint_fail:
    StrCpy $0 ""
  fingerprint_return:
    Pop $7
    Pop $6
    Pop $5
    Pop $4
    Pop $3
    Pop $2
    Pop $1
    Exch $0
FunctionEnd
!macroend
