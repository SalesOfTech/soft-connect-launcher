[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('x86_64-pc-windows-msvc')]
    [string] $Target
)

$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$output = Join-Path $PSScriptRoot '..\target\connect-prompt'
$arguments = @('--locked', '--manifest-path', $manifest, '--target', $Target, '--target-dir', $output, '--release')

& cargo test @arguments
if ($LASTEXITCODE) { throw 'Connect setup prompt tests failed' }
& cargo build @arguments
if ($LASTEXITCODE) { throw 'Connect setup prompt build failed' }

# Render the bundled document in an invisible, temporary WebView2. This
# invocation has no NSIS parent and cannot install, remove or launch Connect.
$helper = Join-Path $output "$Target\release\connect-setup-prompt.exe"
$check = Start-Process -FilePath $helper -ArgumentList '--self-test' -PassThru
try {
    if (!$check.WaitForExit(20000)) {
        $check.Kill()
        throw 'Connect setup prompt self-test timed out'
    }
    if ($check.ExitCode -ne 0) {
        # Fixed stage names only. Never log runtime messages, URLs or paths.
        $stages = @{
            20 = 'missing WebView2 runtime'
            30 = 'environment override'
            31 = 'temporary profile'
            32 = 'STA initialization'
            33 = 'runtime probe'
            34 = 'host window'
            35 = 'startup timer'
            36 = 'browser environment'
            37 = 'browser controller'
            38 = 'browser settings'
            39 = 'event handlers'
            40 = 'navigation start'
            41 = 'local document request'
            42 = 'document load'
            43 = 'waiting for script handshake'
            44 = 'message origin'
            45 = 'message decode'
            46 = 'renderer process'
            47 = 'unexpected navigation'
            48 = 'failed navigation'
        }
        $stage = $stages[$check.ExitCode]
        throw "Connect setup prompt self-test failed ($($check.ExitCode)) $stage"
    }
} finally {
    $check.Dispose()
}
