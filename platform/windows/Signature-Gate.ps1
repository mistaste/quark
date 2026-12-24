# Fail closed. No signature creation, certificate enrollment or publication.
Set-StrictMode -Version Latest

function Assert-QuarkSignedArtifact {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$LiteralPath,
        [Parameter(Mandatory)][ValidatePattern('^[A-Fa-f0-9]{64}$')][string]$ExpectedSha256,
        [Parameter(Mandatory)][ValidatePattern('^[A-Fa-f0-9]{40}$')][string]$ExpectedSignerThumbprint
    )
    $ErrorActionPreference = 'Stop'
    $item = Get-Item -LiteralPath $LiteralPath -Force
    if ($item.PSIsContainer -or $item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Expected an ordinary executable file, not a link or directory.'
    }
    if ($item.Extension -ine '.exe') { throw 'Expected an .exe artifact.' }
    $path = $item.FullName
    $before = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
    if ($before -ine $ExpectedSha256) { throw 'Artifact SHA-256 differs from approved digest.' }
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode' -or
        $null -eq $signature.SignerCertificate) {
        throw ('Artifact lacks a valid embedded Authenticode signature: ' + $signature.Status)
    }
    if ($signature.SignerCertificate.Thumbprint -ine $ExpectedSignerThumbprint) {
        throw 'Artifact signer certificate does not match the approved thumbprint.'
    }
    if ($null -eq $signature.TimeStamperCertificate) {
        throw 'Artifact has no verifiable timestamp certificate.'
    }
    $after = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
    if ($before -ine $after) { throw 'Artifact changed during verification.' }
    [pscustomobject]@{ Path = $path; Sha256 = $after; SignerThumbprint = $signature.SignerCertificate.Thumbprint }
}
