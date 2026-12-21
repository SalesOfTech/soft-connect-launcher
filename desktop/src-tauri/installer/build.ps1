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
    if ($check.ExitCode -eq 20) {
        Write-Warning 'WebView2 is unavailable. NSIS will use the native wizard on this host.'
    } elseif ($check.ExitCode -ne 0) {
        throw "Connect setup prompt self-test failed ($($check.ExitCode))"
    }
} finally {
    $check.Dispose()
}
