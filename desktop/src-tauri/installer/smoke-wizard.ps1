[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or
    $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or $env:RUNNER_OS -cne 'Windows' -or
    $env:GITHUB_REPOSITORY -cne 'SalesOfTech/soft-connect-launcher' -or
    $env:GITHUB_REF -cne 'refs/heads/main' -or $env:GITHUB_EVENT_NAME -cne 'workflow_dispatch') {
    throw 'Wizard tests require the disposable launcher Windows runner'
}

# Reuse Tauri's toolchain. It resolves NSIS_PATH or PATH before its versioned cache.
$compiler = if ($env:NSIS_PATH) {
    Join-Path $env:NSIS_PATH 'makensis.exe'
} else {
    (Get-Command makensis.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
}
if (!$compiler -or !(Test-Path -LiteralPath $compiler -PathType Leaf)) {
    $compiler = Join-Path $env:LOCALAPPDATA 'tauri\NSIS-3.13\makensis.exe'
}
if (!(Test-Path -LiteralPath $compiler -PathType Leaf)) {
    # Fail early, before compiling the application. Seed only the same tool
    # version that the pinned Tauri CLI would download during packaging.
    $archive = Join-Path $env:RUNNER_TEMP 'wizard-nsis-3.13.zip'
    try {
        Invoke-WebRequest -Uri 'https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip' -OutFile $archive
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne 'ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8') {
            throw 'Unexpected NSIS compiler archive'
        }
        Expand-Archive -LiteralPath $archive -DestinationPath "$env:LOCALAPPDATA\tauri"
    } finally {
        if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive -Force }
    }
}
if (!(Test-Path -LiteralPath $compiler -PathType Leaf)) { throw 'Tauri NSIS compiler not found' }

$inputDir = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\target\connect-prompt\wizard-test'))
foreach ($name in 'Wizard.dll', 'connect-setup-test.exe') {
    $file = Get-Item -LiteralPath (Join-Path $inputDir $name)
    if (!$file.Length -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Missing or invalid wizard test components'
    }
}

# The fixture, its plug-ins and its temporary browser profiles stay outside the package.
$root = Join-Path $env:RUNNER_TEMP ("wizard-" + [guid]::NewGuid().ToString('N'))
$exe = Join-Path $root 'check-wizard.exe'
$null = New-Item -ItemType Directory -Path $root
try {
    & $compiler '-V2' '-NOCONFIG' "-DSMOKE_INPUT=$inputDir" "-DSMOKE_OUTPUT=$exe" "$PSScriptRoot\smoke-wizard.nsi"
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw 'Could not compile the isolated wizard'
    }

    $expected = [ordered]@{ install = 41; remove = 42; cancel = 43; native = 44 }
    foreach ($scenario in $expected.Keys) {
        Write-Host "Checking local WebView2 wizard ($scenario)"
        $info = [Diagnostics.ProcessStartInfo]::new($exe)
        $info.UseShellExecute = $false
        $info.WorkingDirectory = $root
        $info.Environment['TEMP'] = $root
        $info.Environment['TMP'] = $root
        $info.Environment['CONNECT_WIZARD_CASE'] = $scenario
        $process = [Diagnostics.Process]::Start($info)
        try {
            if (!$process.WaitForExit(60000)) {
                $process.Kill($true)
                $null = $process.WaitForExit(5000)
                throw "Wizard test timed out ($scenario)"
            }
            if ($process.ExitCode -ne $expected[$scenario]) {
                Write-Warning "Wizard stage $($process.ExitCode) after $([int]($process.ExitTime-$process.StartTime).TotalMilliseconds) ms"
                throw "Wizard test failed ($scenario, exit $($process.ExitCode))"
            }
            Write-Host "Wizard test passed ($scenario)"
        } finally { $process.Dispose() }
    }
} finally {
    # Native fallback may return before the helper finishes closing WebView2.
    # Let the helper clean its own profile before removing the fixture tree.
    for ($retry = 0; $retry -lt 60; $retry++) {
        if (!(Get-ChildItem -LiteralPath $root -Directory -Filter 'connect-prompt-*')) { break }
        Start-Sleep -Milliseconds 250
    }
    for ($retry = 0; $retry -le 60; $retry++) {
        if (!(Test-Path -LiteralPath $root)) { break }
        try {
            Remove-Item -LiteralPath $root -Recurse -Force
            break
        } catch {
            if ($retry -ge 60) { throw }
            Start-Sleep -Milliseconds 250
        }
    }
}
