; Registry-free, file-read-only unit harness for the shared installer policy.
; No install directory, payload, registry commands, or user settings.
Unicode true
RequestExecutionLevel user
SilentInstall silent
AutoCloseWindow true
Name "Quark transaction unit fixture"
!ifndef TEST_OUTPUT
  !error "Dedicated test output path required"
!endif
!ifndef TEST_A
  !error "Synthetic test files required"
!endif
OutFile "${TEST_OUTPUT}"
!include "LogicLib.nsh"
!include "TransactionPolicy.nsh"
Var DirOwned
Var ProgOwned
Var AlternateTouched
Var ShortcutOwned
Var CleanupError
Var Trace
Var FakeFailure
Var Mask
Var Expected
Var ExpectedError
Var TestCount

Function CleanupAssociation
  StrCpy $Trace "$Trace A"
  ${If} $FakeFailure == 1
    StrCpy $CleanupError 1
  ${EndIf}
FunctionEnd
Function CleanupShortcut
  StrCpy $Trace "$Trace S"
  ${If} $FakeFailure == 2
    StrCpy $CleanupError 1
  ${EndIf}
FunctionEnd
Function CleanupPayload
  StrCpy $Trace "$Trace P"
  ${If} $FakeFailure == 3
    StrCpy $CleanupError 1
  ${EndIf}
FunctionEnd
Function CleanupRecovery
  StrCpy $Trace "$Trace R"
  ${If} $FakeFailure == 4
    StrCpy $CleanupError 1
  ${EndIf}
FunctionEnd
Function FinishDirectory
  StrCpy $Trace "$Trace D"
  ${If} $FakeFailure == 5
    StrCpy $CleanupError 1
  ${EndIf}
FunctionEnd

!insertmacro DefineShortcutFingerprint ""
Function .onInit
  StrCpy $Mask 0
  StrCpy $TestCount 0
  mask_loop:
    StrCpy $FakeFailure 0
    fail_loop:
      IntOp $DirOwned $Mask & 1
      IntOp $ShortcutOwned $Mask & 2
      IntOp $ShortcutOwned $ShortcutOwned >> 1
      IntOp $ProgOwned $Mask & 4
      IntOp $ProgOwned $ProgOwned >> 2
      IntOp $AlternateTouched $Mask & 8
      IntOp $AlternateTouched $AlternateTouched >> 3
      IntOp $CleanupError $Mask & 16
      IntOp $CleanupError $CleanupError >> 4
      StrCpy $ExpectedError $CleanupError
      StrCpy $Trace ""
      StrCpy $Expected ""
      IntOp $0 $Mask & 12
      ${If} $0 != 0
        StrCpy $Expected "$Expected A"
        ${If} $FakeFailure == 1
          StrCpy $ExpectedError 1
        ${EndIf}
      ${EndIf}
      ${If} $ShortcutOwned == 1
        StrCpy $Expected "$Expected S"
        ${If} $FakeFailure == 2
          StrCpy $ExpectedError 1
        ${EndIf}
      ${EndIf}
      ${If} $DirOwned == 1
        StrCpy $Expected "$Expected P"
        ${If} $FakeFailure == 3
          StrCpy $ExpectedError 1
        ${EndIf}
      ${EndIf}
      ${If} $ExpectedError == 0
        StrCpy $Expected "$Expected R"
        ${If} $FakeFailure == 4
          StrCpy $ExpectedError 1
        ${EndIf}
      ${EndIf}
      ${If} $ExpectedError == 0
      ${AndIf} $DirOwned == 1
        StrCpy $Expected "$Expected D"
        ${If} $FakeFailure == 5
          StrCpy $ExpectedError 1
        ${EndIf}
      ${EndIf}
      !insertmacro QuarkRollbackSteps ""
      StrCmp $Trace $Expected 0 fail
      StrCmp $CleanupError $ExpectedError 0 fail
      IntOp $TestCount $TestCount + 1
      IntOp $FakeFailure $FakeFailure + 1
      IntCmp $FakeFailure 6 next_mask fail_loop fail
    next_mask:
      IntOp $Mask $Mask + 1
      IntCmp $Mask 32 fingerprint_tests mask_loop fail
  fingerprint_tests:
    StrCmp $TestCount 192 0 fail
    Push "${TEST_A}"
    Call ShortcutFingerprint
    Pop $0
    StrCmp $0 "9:-873187034" 0 fail
    Push "${TEST_B}"
    Call ShortcutFingerprint
    Pop $1
    StrCmp $0 $1 0 fail
    Push "${TEST_C}"
    Call ShortcutFingerprint
    Pop $1
    StrCmp $0 $1 fail 0
    Push "${TEST_EMPTY}"
    Call ShortcutFingerprint
    Pop $1
    StrCmp $1 "" 0 fail
    Push "${TEST_BIG}"
    Call ShortcutFingerprint
    Pop $1
    StrCmp $1 "" 0 fail
    Push "${TEST_MISSING}"
    Call ShortcutFingerprint
    Pop $1
    StrCmp $1 "" 0 fail
    SetErrorLevel 0
    Quit
  fail:
    SetErrorLevel 23
    Quit
FunctionEnd
Section "No system operations"
SectionEnd
