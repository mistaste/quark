param(
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference = 'Stop'
$binaryPath = (Resolve-Path -LiteralPath $Binary).ProviderPath
if (Test-Path -LiteralPath $OutputDirectory) { throw 'Use a new results directory' }
$results = [IO.Path]::GetFullPath($OutputDirectory, (Get-Location).ProviderPath)
New-Item -ItemType Directory -Path $results | Out-Null
$tempRoot = (Resolve-Path -LiteralPath ([IO.Path]::GetTempPath())).ProviderPath.TrimEnd([char]92)
$fixture = Join-Path $tempRoot ('quark-bench-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $fixture | Out-Null

function Invoke-Benchmark([string[]]$Arguments) {
    # Use a literal argument vector rather than a shell-built command.
    $si = [Diagnostics.ProcessStartInfo]::new()
    $si.FileName = $binaryPath
    $si.UseShellExecute = $false
    $si.CreateNoWindow = $true
    $si.RedirectStandardOutput = $true
    $si.RedirectStandardError = $true
    foreach ($argument in $Arguments) { [void]$si.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::new()
    $process.StartInfo = $si
    try {
        if (-not $process.Start()) { throw 'Could not start benchmark' }
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $peak = 0L
        do {
            try {
                $process.Refresh()
                $peak = [Math]::Max($peak, $process.PeakWorkingSet64)
            } catch { }
            if (-not $process.HasExited) { Start-Sleep -Milliseconds 5 }
        } until ($process.HasExited)
        $process.WaitForExit()
        try { $peak = [Math]::Max($peak, $process.PeakWorkingSet64) } catch {}
        if ($process.ExitCode -ne 0) {
            throw "Benchmark exit $($process.ExitCode): $($stderr.Result)"
        }
        [pscustomobject]@{ Text = $stdout.Result.TrimEnd(); Stderr = $stderr.Result; Peak = if ($peak -gt 0) {$peak} else {$null} }
    } finally { $process.Dispose() }
}

try {
    foreach ($mode in @('open', 'small')) {
        $run = Invoke-Benchmark -Arguments @($mode)
        @('mode,dataset,lanes,run,entries,payload_bytes_per_entry,archive_bytes,ms', $run.Text) |
            Set-Content -LiteralPath (Join-Path $results "windows-$mode.csv") -Encoding utf8
        @("sampled_peak_working_set_bytes=$($run.Peak)", $run.Stderr) |
            Set-Content -LiteralPath (Join-Path $results "windows-$mode.memory.txt") -Encoding utf8
    }
    $sessionResults = Join-Path $results 'windows-session.csv'
    'mode,dataset,lanes,run,entries,payload_bytes_per_entry,archive_bytes,open_ms,search_ms,nodes,index_retained_bytes,dirs,sampled_peak_working_set_bytes' |
        Set-Content -LiteralPath $sessionResults -Encoding utf8
    foreach ($dataset in @('grouped_2k', 'shuffled_2k', 'shuffled_100k')) {
        $archive = Join-Path $fixture "$dataset.zip"
        $null = Invoke-Benchmark -Arguments @('prepare', $dataset, $archive)
        for ($i = 1; $i -le 24; $i++) {
            $run = Invoke-Benchmark -Arguments @('session', $dataset, $archive, "$i")
            if ($i -ge 4) { "$($run.Text),$($run.Peak)" | Add-Content -LiteralPath $sessionResults -Encoding utf8 }
        }
        Remove-Item -LiteralPath $archive
    }
    Write-Output "Benchmark results: $results"
} finally {
    # This directory was created exclusively by this invocation.
    $resolved = (Resolve-Path -LiteralPath $fixture).ProviderPath
    if ($resolved -eq $fixture -and $resolved.StartsWith($tempRoot + '\quark-bench-', [StringComparison]::OrdinalIgnoreCase)) {
        foreach ($file in (Get-ChildItem -LiteralPath $resolved -File -Force)) {
            if ($file.Name -in @('grouped_2k.zip', 'shuffled_2k.zip', 'shuffled_100k.zip') -and
                -not ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                Remove-Item -LiteralPath $file.FullName
            }
        }
        if (-not (Get-ChildItem -LiteralPath $resolved -Force)) { Remove-Item -LiteralPath $resolved }
    }
}
