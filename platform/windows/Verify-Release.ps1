[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Payload,
    [Parameter(Mandatory)][string]$PayloadSha256,
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][string]$InstallerSha256,
    [Parameter(Mandatory)][string]$InstalledUninstaller,
    [Parameter(Mandatory)][string]$UninstallerSha256,
    [Parameter(Mandatory)][string]$ExpectedSignerThumbprint
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Signature-Gate.ps1')
# InstalledUninstaller must be obtained from the exact candidate installer in
# an isolated clean VM. This script does not execute installers itself.
$payloadResult = Assert-QuarkSignedArtifact $Payload $PayloadSha256 $ExpectedSignerThumbprint
$installerResult = Assert-QuarkSignedArtifact $Installer $InstallerSha256 $ExpectedSignerThumbprint
$uninstallerResult = Assert-QuarkSignedArtifact $InstalledUninstaller $UninstallerSha256 $ExpectedSignerThumbprint
if (@(@($payloadResult.Path, $installerResult.Path, $uninstallerResult.Path) | Select-Object -Unique).Count -ne 3) {
    throw 'Three distinct payload/installer/uninstaller artifacts are required.'
}
[pscustomobject]@{
    Payload = $payloadResult
    Installer = $installerResult
    InstalledUninstaller = $uninstallerResult
    SignatureGate = 'Passed (not an install/uninstall or SmartScreen acceptance test)'
}
