#Requires -Version 7.0
<#
.SYNOPSIS
    Self-test for bilidd/scripts/e2e-tools/proxy.py: HTTPS CONNECT tunnel + concurrent requests.

.DESCRIPTION
    Starts proxy.py on a random loopback port (--port 0), then:
      1. curl.exe through the proxy to https://www.bilibili.com -> expect 200
      2. two concurrent curl.exe requests                     -> expect 200,200
      3. asserts proxy.log contains CONNECT www.bilibili.com:443
    proxy.py stdout is read through a redirected pipe (the same way an E2E
    harness should read the "READY <port>" line). The proxy process is ALWAYS
    stopped and temp files removed in a finally block. proxy.log is kept.

.EXAMPLE
    pwsh -NoProfile -File ./bilidd/scripts/e2e-tools/selftest.ps1

.EXAMPLE
    pwsh -NoProfile -File ./bilidd/scripts/e2e-tools/selftest.ps1 -Python C:/path/to/python.exe
#>
[CmdletBinding()]
param(
    [string]$Python = '',
    [string]$LogPath = '',
    [int]$Port = 0,
    [string]$TargetUrl = 'https://www.bilibili.com'
)

$ErrorActionPreference = 'Stop'

$scriptDir = $PSScriptRoot
if (-not $LogPath) { $LogPath = Join-Path $scriptDir 'proxy.log' }

$proxyScript = Join-Path $scriptDir 'proxy.py'
if (-not (Test-Path -LiteralPath $proxyScript)) {
    throw "proxy.py not found: $proxyScript"
}

$tmp = @{
    curlA = Join-Path $scriptDir 'curl-a.tmp'
    curlB = Join-Path $scriptDir 'curl-b.tmp'
}

function Resolve-Python {
    param([string]$Explicit)
    if ($Explicit) {
        if (-not (Test-Path -LiteralPath $Explicit)) { throw "Python not found: $Explicit" }
        return (Resolve-Path -LiteralPath $Explicit).Path
    }
    if ($env:BILIDD_E2E_PYTHON) {
        if (-not (Test-Path -LiteralPath $env:BILIDD_E2E_PYTHON)) {
            throw "BILIDD_E2E_PYTHON points to a missing file: $($env:BILIDD_E2E_PYTHON)"
        }
        return (Resolve-Path -LiteralPath $env:BILIDD_E2E_PYTHON).Path
    }
    # bundled python shipped with the DSH runtime (preferred)
    $bundled = Join-Path $env:USERPROFILE '.dsh' 'dsh-runtimes' 'dsh-primary-runtime' 'dependencies' 'python' 'python.exe'
    if (Test-Path -LiteralPath $bundled) { return $bundled }
    foreach ($candidate in @('python', 'py')) {
        $cmd = Get-Command $candidate -ErrorAction SilentlyContinue
        if ($cmd) { return $cmd.Source }
    }
    throw 'No Python interpreter found; pass -Python <absolute path>.'
}

function Read-SharedText {
    param([string]$Path)
    for ($i = 0; $i -lt 20; $i++) {
        if (Test-Path -LiteralPath $Path) {
            try { return [System.IO.File]::ReadAllText($Path) } catch { }
        }
        Start-Sleep -Milliseconds 100
    }
    return ''
}

function Stop-TestProcess {
    param($Process)
    if ($null -eq $Process) { return }
    try {
        if (-not $Process.HasExited) {
            $Process.Kill()
            $null = $Process.WaitForExit(5000)
        }
    } catch {
        # ignore: cleanup must not mask the real result
    }
}

$pythonExe = Resolve-Python -Explicit $Python
$curlExe = (Get-Command curl.exe -ErrorAction Stop).Source

# clean slate for evidence and temp files
Remove-Item -LiteralPath $LogPath -Force -ErrorAction SilentlyContinue
foreach ($file in $tmp.Values) { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }

$proxyProc = $null
try {
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $pythonExe
    $psi.ArgumentList.Add($proxyScript)
    $psi.ArgumentList.Add('--port')
    $psi.ArgumentList.Add("$Port")
    $psi.ArgumentList.Add('--log')
    $psi.ArgumentList.Add($LogPath)
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $proxyProc = [System.Diagnostics.Process]::Start($psi)

    # -- wait for "READY <port>" on the proxy stdout pipe -----------------
    $readyTask = $proxyProc.StandardOutput.ReadLineAsync()
    if (-not $readyTask.Wait(20000)) {
        throw 'proxy did not print READY within 20s'
    }
    $readyLine = "$($readyTask.Result)".Trim()
    if ($readyLine -notmatch 'READY (\d+)') {
        throw "unexpected proxy stdout first line: '$readyLine'"
    }
    $proxyPort = [int]$Matches[1]

    Write-Host "PYTHON=$pythonExe"
    Write-Host "PYTHON_VERSION=$(& $pythonExe --version)"
    Write-Host "PROXY_LOG=$LogPath"
    Write-Host "READY_LINE=$readyLine"
    Write-Host "PROXY_PORT=$proxyPort"

    $proxyUrl = "http://127.0.0.1:$proxyPort"

    # -- 1) single HTTPS request through the proxy ------------------------
    $statusSingle = (& $curlExe -x $proxyUrl -s -o NUL -w '%{http_code}' --max-time 30 $TargetUrl) -join ''
    $statusSingle = $statusSingle.Trim()
    Write-Host "CURL_STATUS_SINGLE=$statusSingle"

    # -- 2) two concurrent HTTPS requests through the proxy ---------------
    $curlCommon = @{
        FilePath     = $curlExe
        ArgumentList = @('-x', $proxyUrl, '-s', '-o', 'NUL', '-w', '%{http_code}', '--max-time', '30', $TargetUrl)
        PassThru     = $true
        NoNewWindow  = $true
    }
    $curlArgsA = $curlCommon.Clone()
    $curlArgsA.RedirectStandardOutput = $tmp.curlA
    $curlArgsB = $curlCommon.Clone()
    $curlArgsB.RedirectStandardOutput = $tmp.curlB
    $curlA = Start-Process @curlArgsA
    $curlB = Start-Process @curlArgsB
    foreach ($curlProc in @($curlA, $curlB)) {
        if (-not $curlProc.WaitForExit(60000)) {
            throw "concurrent curl timed out (pid $($curlProc.Id))"
        }
    }
    $statusA = (Read-SharedText -Path $tmp.curlA).Trim()
    $statusB = (Read-SharedText -Path $tmp.curlB).Trim()
    Write-Host "CURL_STATUS_CONCURRENT=$statusA,$statusB"

    if ($proxyProc.HasExited) {
        throw "proxy crashed during test (exit code $($proxyProc.ExitCode))"
    }

    # -- 3) inspect the proxy log ----------------------------------------
    $logLines = @()
    if (Test-Path -LiteralPath $LogPath) { $logLines = @(Get-Content -LiteralPath $LogPath) }
    $connectLines = @($logLines | Where-Object { $_.Contains('CONNECT ') })
    $hasBilibili = [bool]($logLines | Where-Object { $_.Contains('CONNECT www.bilibili.com:443') })
    Write-Host "LOG_CONNECT_LINES=$($connectLines.Count)"
    Write-Host "LOG_HAS_BILIBILI_CONNECT=$hasBilibili"
    Write-Host 'LOG_SAMPLE:'
    foreach ($line in @($logLines | Select-Object -Last 6)) { Write-Host "  $line" }

    # -- assertions -------------------------------------------------------
    if ($statusSingle -ne '200') { throw "expected single curl HTTP 200, got '$statusSingle'" }
    if ($statusA -ne '200' -or $statusB -ne '200') {
        throw "expected concurrent curls HTTP 200,200, got '$statusA,$statusB'"
    }
    if ($connectLines.Count -lt 3) {
        throw "expected at least 3 CONNECT log lines, got $($connectLines.Count)"
    }
    if (-not $hasBilibili) {
        throw 'proxy.log has no CONNECT www.bilibili.com:443 line'
    }

    Write-Host 'SELFTEST PASS'
}
finally {
    Stop-TestProcess -Process $proxyProc
    $stopped = $true
    if ($null -ne $proxyProc) {
        try { $stopped = $proxyProc.HasExited } catch { }
    }
    foreach ($file in $tmp.Values) { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
    Write-Host "PROXY_PROCESS_STOPPED=$stopped"
}

if ($null -eq $proxyProc -or -not $proxyProc.HasExited) {
    throw 'proxy process was not stopped cleanly'
}
exit 0
