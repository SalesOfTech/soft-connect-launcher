[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('x86_64-pc-windows-msvc')]
    [string] $Target
)

$ErrorActionPreference = 'Stop'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs -or $LASTEXITCODE) { throw 'MSVC with x86 support is required for the NSIS adapter' }
$vc = Join-Path $vs 'VC\Auxiliary\Build\vcvars32.bat'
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
    # Allow startup, browser shutdown and temporary profile removal.
    if (!$check.WaitForExit(40000)) {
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
            49 = 'temporary profile still locked after WebView2 shutdown'
            50 = 'browser controller startup timeout'
        }
        $stage = $stages[$check.ExitCode]
        throw "Connect setup prompt self-test failed ($($check.ExitCode)) $stage"
    }
} finally {
    $check.Dispose()
}

# The 32-bit NSIS adapter hosts no HTML. Build with the x86 environment
# scoped to cmd.exe so it cannot change the x64 Rust/linker configuration.
foreach ($dir in 'wizard', 'wizard-test') {
    $folder = Join-Path $output $dir
    $null = New-Item -ItemType Directory -Force -Path $folder
    $flags = if ($dir -eq 'wizard-test') { '/DCONNECT_WIZARD_TEST' } else { '' }
    Push-Location -LiteralPath $folder
    try {
        $command = 'call "{0}" && cl.exe /nologo /std:c++17 /O1 /MT /W4 /WX /LD {1} "{2}\wizard.cpp" /link /OUT:Wizard.dll user32.lib advapi32.lib comctl32.lib' -f $vc, $flags, $PSScriptRoot
        & $env:ComSpec /d /c $command
        if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath 'Wizard.dll')) {
            throw "Could not build $dir"
        }
    } finally { Pop-Location }
}

$testOutput = Join-Path $output 'fixture'
& cargo build --locked --manifest-path $manifest --target $Target --target-dir $testOutput --release --features wizard-test
if ($LASTEXITCODE) { throw 'Connect wizard fixture build failed' }
Copy-Item -LiteralPath "$testOutput\$Target\release\connect-setup-prompt.exe" -Destination "$output\wizard-test\connect-setup-test.exe" -Force
node "$PSScriptRoot\template.mjs" ([IO.Path]::GetFullPath("$output\installer.nsi"))
if ($LASTEXITCODE) { throw 'Could not prepare the reviewed NSIS template' }
