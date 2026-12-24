[CmdletBinding()]
param([Parameter(Mandatory)][string]$FixtureParent, [string]$Compiler)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot 'Signature-Gate.ps1')
function Assert([bool]$condition, [string]$description) {
    if (-not $condition) { throw "Failed: $description" }
    Write-Output "PASS: $description"
}
$source = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'Quark.nsi') -Raw
Assert ($source -match '(?m)^RequestExecutionLevel user\s*$') 'per-user privileges'
Assert ($source -match 'SHChangeNotify\(i 0x08000000') 'shell notification registered'
Assert ($source -match '(?m)^Section /o "Show Quark in Open with') 'association explicitly opt-in'
$registry = @($source -split "\r?\n" | Where-Object { $_ -match '^\s*WriteReg' })
Assert (@($registry | Where-Object { $_ -notmatch '^\s*WriteReg(?:Str|DWORD) HKCU' }).Count -eq 0) 'all raw writes in HKCU'
$openwith = [regex]::Match($source, '(?ms)^Section /o "Show Quark in Open with.*?^SectionEnd').Value
Assert ($openwith -match 'AcquireKey "\$\{PROG_KEY\}"' -and $openwith -match 'WriteString "\$\{ZIP_ALTERNATES\}" "\$\{PROG_ID\}"') 'association writes gated by optional section'
Assert ($source -notmatch 'UserChoice.*WriteReg|WriteReg.*UserChoice|WriteReg.*OpenWithList|DeleteRegKey (?!/ifempty)') 'no default override or recursive key deletion'
Assert ($source.Contains('!define OPEN_COMMAND ''"$INSTDIR\Quark.exe" --open "%1"''')) 'one quoted literal path passed to GUI'
Assert ($source.Contains('!define UNINSTALL_COMMAND ''"$INSTDIR\Uninstall.exe"''')) 'quoted uninstall command'
Assert ($source -notmatch '(?m)^\s*RMDir /r|^\s*Exec(?:Wait|Shell)?\s') 'no recursive file deletion or automatic launch'
Assert ($source -match 'IfFileExists "\$INSTDIR" blocked') 'existing install directory rejected'
Assert ($source -match 'CreateDirectoryW\(w "\$INSTDIR",p 0\)') 'install directory acquired atomically'
Assert ($source -match 'RegCreateKeyExW' -and $source -match 'StrCmp \$2 1 0 \$\{Failure\}') 'new private registry key disposition required'
Assert ($source -match 'RegQueryValueExW') 'existing registration queried by native API'
Assert ($source -match 'MoveFileExW\(w "\$INSTDIR\\shortcut.pending.lnk",w "\$SMPROGRAMS\\Osyris Quark.lnk",i 0\)') 'shortcut published without replace'
Assert ($source -match 'Function \.onInstFailed\s+Call RollbackInstall' -and $source -match 'Function \.onUserAbort\s+Call RollbackInstall') 'controlled failure and cancellation invoke rollback'
Assert ($source -match '!insertmacro QuarkRollbackSteps ""' -and $source -match '!insertmacro QuarkRollbackSteps "un\."') 'rollback and uninstall share cleanup policy'
Assert ($source -match '(?ms)!ifdef BUILD_FIXTURE\s+MessageBox.*?Abort\s+!endif') 'synthetic compiled fixture cannot run'
# Actual UTF-16 Windows parser: no process or shell launched.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class QuarkArgvProbe {
  [DllImport("shell32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
  static extern IntPtr CommandLineToArgvW(string cmd, out int n);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  public static string[] Parse(string cmd) {
    int n; IntPtr argv = CommandLineToArgvW(cmd, out n);
    if (argv == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
    try {
      string[] result = new string[n];
      for (int i=0;i<n;i++) result[i] = Marshal.PtrToStringUni(Marshal.ReadIntPtr(argv, i*IntPtr.Size));
      return result;
    } finally { LocalFree(argv); }
  }
}
'@
$exe = 'D:\Program Files\Quark\Quark.exe'
foreach($file in @('D:\My files\archive.zip','D:\test\--archive.zip','D:\test\a & b (1) %temp%.zip', ('D:\test\'+[char]0x0430+[char]0x0431+'-'+[char]0x4E2D+'.zip'))) {
    $cmd = '"' + $exe + '" --open "' + $file + '"'
    $argv = [QuarkArgvProbe]::Parse($cmd)
    Assert ($argv.Count -eq 3 -and $argv[0] -ceq $exe -and $argv[1] -ceq '--open' -and $argv[2] -ceq $file) 'native argv round trip'
}
$parent = Get-Item -LiteralPath $FixtureParent -Force
if (-not $parent.PSIsContainer -or $parent.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Invalid fixture parent' }
$fixture = Join-Path $parent.FullName ('signature-fixture-' + [Guid]::NewGuid().ToString('N') + '.exe')
if (Test-Path -LiteralPath $fixture) { throw 'Fixture collision' }
try {
    [IO.File]::WriteAllBytes($fixture,[byte[]](0x4d,0x5a,0x00,0x01))
    $hash = (Get-FileHash -LiteralPath $fixture -Algorithm SHA256).Hash
    $thumb = ('1' * 40)
    $unsignedRejected = $false
    try { $null = Assert-QuarkSignedArtifact $fixture $hash $thumb } catch {
        $unsignedRejected = $_.Exception.Message -match 'valid embedded Authenticode'
    }
    Assert $unsignedRejected 'unsigned real file rejected by Authenticode gate'
    $wrongDigestRejected = $false
    try { $null = Assert-QuarkSignedArtifact $fixture ('0' * 64) $thumb } catch {
        $wrongDigestRejected = $_.Exception.Message -match 'SHA-256 differs'
    }
    Assert $wrongDigestRejected 'incorrect digest independently rejected'
} finally {
    if (Test-Path -LiteralPath $fixture -PathType Leaf) {
        $resolved = (Get-Item -LiteralPath $fixture -Force).FullName
        if ($resolved -ceq $fixture -and $resolved.StartsWith($parent.FullName+'\',[StringComparison]::OrdinalIgnoreCase)) {
            Remove-Item -LiteralPath $resolved -Force
        }
    }
}
if ($Compiler) {
    $compilerItem = Get-Item -LiteralPath $Compiler -Force
    if ($compilerItem.Name -ine 'makensis.exe') { throw 'Use the trusted installed makensis.exe' }
    $compileDir = Join-Path $parent.FullName ('nsis-fixture-' + [Guid]::NewGuid().ToString('N'))
    if (Test-Path -LiteralPath $compileDir) { throw 'Fixture collision' }
    $null = New-Item -Path $compileDir -ItemType Directory
    try {
        $dummy = Join-Path $compileDir 'Quark.exe'
        [IO.File]::WriteAllBytes($dummy,[byte[]](0x4d,0x5a,0x00,0x01))
        $preprocessed = @(& $compilerItem.FullName /PPO "/DQUARK_PAYLOAD=$dummy" "/DQUARK_OUTPUT=$compileDir" /DBUILD_FIXTURE (Join-Path $PSScriptRoot 'Quark.nsi'))
        if ($LASTEXITCODE -ne 0) { throw 'NSIS preprocessing failed' }
        $writes = @($preprocessed | Where-Object { $_ -match '^\s*WriteReg(Str|DWORD)' })
        Assert ($writes.Count -eq 14) 'exact preprocessed registry write set'
        Assert (@($writes | Where-Object { $_ -notmatch '^\s*WriteReg(?:Str|DWORD) HKCU' }).Count -eq 0) 'all preprocessed writes in HKCU'
        $zipWrites = @($writes | Where-Object { $_ -match 'Software\\Classes\\\.zip' })
        Assert ($zipWrites.Count -eq 1 -and $zipWrites[0] -match 'OpenWithProgids" "Osyris\.Quark\.Zip\.1" ""') 'only named alternate handler written in shared ZIP key'
        Assert (@($writes | Where-Object { $_ -match 'shell\\open\\command" "" ''"\$INSTDIR\\Quark.exe" --open "%1"''' }).Count -eq 1) 'expanded Open command preserves quotes'
        Assert (@($writes | Where-Object { $_ -match 'UninstallString" ''"\$INSTDIR\\Uninstall.exe"''' }).Count -eq 1) 'expanded uninstall command preserves quotes'
        & $compilerItem.FullName /V2 "/DQUARK_PAYLOAD=$dummy" "/DQUARK_OUTPUT=$compileDir" /DBUILD_FIXTURE (Join-Path $PSScriptRoot 'Quark.nsi')
        if ($LASTEXITCODE -ne 0) { throw 'NSIS fixture compile failed' }
        $built = Join-Path $compileDir 'Quark-0.1.0-windows-x64-fixture.exe'
        Assert (Test-Path -LiteralPath $built -PathType Leaf) 'actual NSIS fixture compilation'
        Get-FileHash -LiteralPath $built -Algorithm SHA256
    } finally {
        $owned = Get-Item -LiteralPath $compileDir -Force
        if ($owned.FullName -ceq $compileDir -and $owned.FullName.StartsWith($parent.FullName+'\nsis-fixture-',[StringComparison]::OrdinalIgnoreCase) -and -not ($owned.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            Remove-Item -LiteralPath $owned.FullName -Recurse -Force
        }
    }
}
Write-Output 'Scaffold test complete. No installation or registry writes occurred.'
