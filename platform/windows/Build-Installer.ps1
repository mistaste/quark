[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Payload,
    [Parameter(Mandatory)][string]$PayloadSha256,
    [Parameter(Mandatory)][string]$ExpectedSignerThumbprint,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [Parameter(Mandatory)][string]$Compiler
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Signature-Gate.ps1')
$verified = Assert-QuarkSignedArtifact $Payload $PayloadSha256 $ExpectedSignerThumbprint
if ([IO.Path]::GetFileName($verified.Path) -ine 'Quark.exe') {
    throw 'Payload must be Quark.exe.'
}
$output = Get-Item -LiteralPath $OutputDirectory -Force
if (-not $output.PSIsContainer -or ($output.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Use a dedicated ordinary output directory.'
}
if (Get-ChildItem -LiteralPath $output.FullName -Force | Select-Object -First 1) {
    throw 'Output directory must be empty; no overwrite allowed.'
}
$iscc = Get-Item -LiteralPath $Compiler -Force
if ($iscc.PSIsContainer -or $iscc.Name -ine 'makensis.exe' -or ($iscc.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Provide the trusted installed makensis.exe explicitly.'
}
# Only trusted, separately installed compiler and source-controlled script.
# Outputs remain -dev, unsigned and must NOT be distributed.
& $iscc.FullName "/DQUARK_PAYLOAD=$($verified.Path)" "/DQUARK_OUTPUT=$($output.FullName)" (Join-Path $PSScriptRoot 'Quark.nsi')
if ($LASTEXITCODE -ne 0) { throw ('NSIS compilation failed: ' + $LASTEXITCODE) }
$null = Assert-QuarkSignedArtifact $verified.Path $PayloadSha256 $ExpectedSignerThumbprint
$artifact = Join-Path $output.FullName 'Quark-0.1.0-windows-x64-dev.exe'
if (-not (Test-Path -LiteralPath $artifact -PathType Leaf)) { throw 'Expected development installer missing.' }
Get-FileHash -LiteralPath $artifact -Algorithm SHA256
Write-Warning 'Development installer only. Do not distribute. A separately authorized signing pipeline and a clean-VM signed uninstaller check are still required.'
