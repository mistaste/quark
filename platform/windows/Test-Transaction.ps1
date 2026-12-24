[CmdletBinding()]
param([Parameter(Mandatory)][string]$FixtureParent, [Parameter(Mandatory)][string]$Compiler)
$ErrorActionPreference = 'Stop'
$parent = Get-Item -LiteralPath $FixtureParent -Force
if (-not $parent.PSIsContainer -or ($parent.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Use a dedicated ordinary fixture parent.'
}
$iscc = Get-Item -LiteralPath $Compiler -Force
if ($iscc.Name -ine 'makensis.exe' -or $iscc.PSIsContainer -or ($iscc.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Supply a trusted installed makensis.exe.'
}
$dir = Join-Path $parent.FullName ('quark-txn-' + [Guid]::NewGuid().ToString('N'))
if (Test-Path -LiteralPath $dir) { throw 'Fixture collision.' }
$null = New-Item -ItemType Directory -Path $dir
$previousTemp = $env:TEMP
$previousTmp = $env:TMP
try {
    $env:TEMP = $dir
    $env:TMP = $dir
    $a = Join-Path $dir 'a.bin'; $b = Join-Path $dir 'b.bin'; $c = Join-Path $dir 'c.bin'
    $empty = Join-Path $dir 'empty.bin'; $big = Join-Path $dir 'big.bin'; $missing = Join-Path $dir 'missing.bin'
    $out = Join-Path $dir 'transaction-check.exe'
    [IO.File]::WriteAllBytes($a, [Text.Encoding]::ASCII.GetBytes('123456789'))
    [IO.File]::WriteAllBytes($b, [Text.Encoding]::ASCII.GetBytes('123456789'))
    [IO.File]::WriteAllBytes($c, [Text.Encoding]::ASCII.GetBytes('123456780'))
    [IO.File]::WriteAllBytes($empty, [byte[]]@())
    $stream = [IO.File]::Create($big)
    try { $stream.SetLength(1048577) } finally { $stream.Dispose() }
    $source = Join-Path $PSScriptRoot 'Transaction-Fixture.nsi'
    & $iscc.FullName /V2 "/DTEST_OUTPUT=$out" "/DTEST_A=$a" "/DTEST_B=$b" "/DTEST_C=$c" "/DTEST_EMPTY=$empty" "/DTEST_BIG=$big" "/DTEST_MISSING=$missing" $source
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $out -PathType Leaf)) { throw 'Unit fixture compilation failed.' }
    # This executable contains only pure state transitions and file reads; no
    # installer payload, file writes, registry commands, or system changes.
    $process = Start-Process -FilePath $out -ArgumentList '/S' -WindowStyle Hidden -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw ('Transaction test failed: exit ' + $process.ExitCode) }
    Write-Output 'PASS: 192 registry-free shared rollback-policy state/failure cases.'
    Write-Output 'PASS: exact CRC32, identical and changed data, empty/oversize/missing file rejection.'
} finally {
    $env:TEMP = $previousTemp
    $env:TMP = $previousTmp
    $owned = Get-Item -LiteralPath $dir -Force
    if ($owned.FullName -ceq $dir -and $owned.FullName.StartsWith($parent.FullName+'\quark-txn-',[StringComparison]::OrdinalIgnoreCase) -and -not ($owned.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        $links = @(Get-ChildItem -LiteralPath $owned.FullName -Recurse -Force -Attributes ReparsePoint)
        if ($links.Count -eq 0) { Remove-Item -LiteralPath $owned.FullName -Recurse -Force }
    }
}
