[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Installer,
    [Parameter(Mandatory)][string] $Binary
)

$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or
    $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or $env:RUNNER_OS -cne 'Windows' -or
    $env:GITHUB_REPOSITORY -cne 'SalesOfTech/soft-connect-launcher' -or
    $env:GITHUB_REF -cne 'refs/heads/main' -or $env:GITHUB_EVENT_NAME -cne 'workflow_dispatch') {
    throw 'Package smoke tests require the disposable launcher Windows runner'
}

# Only exercise the outputs from this checkout, never an arbitrary executable.
$release = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\target\x86_64-pc-windows-msvc\release'))
$setup = Get-Item -LiteralPath $Installer
$app = Get-Item -LiteralPath $Binary
if ($setup.DirectoryName -ne "$release\bundle\nsis" -or $setup.Name -notlike '*-setup.exe' -or
    $app.FullName -ne "$release\soft-connect.exe" -or !$app.Length -or !$setup.Length -or
    ($setup.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    ($app.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    ![IO.Path]::IsPathFullyQualified($env:RUNNER_TEMP) -or
    $env:RUNNER_TEMP -match '["/\r\n]' -or !(Test-Path -LiteralPath $env:RUNNER_TEMP -PathType Container)) {
    throw 'Unexpected Windows package or temporary directory'
}

$profiles = @("$env:APPDATA\tech.salesof.connect", "$env:LOCALAPPDATA\tech.salesof.connect")
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SOFT.Connect'
$protocol = 'HKCU:\Software\Classes\softconnect'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$existing = $profiles + @(
    "$env:LOCALAPPDATA\SOFT.Connect", $uninstallKey, $protocol,
    'HKCU:\Software\salesof\SOFT.Connect', 'HKCU:\Software\SalesOfTech\SOFT.Connect',
    'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SOFT.Connect',
    'HKLM:\Software\Classes\softconnect'
)
foreach ($path in $existing) {
    if (Test-Path -LiteralPath $path) { throw 'Refusing to touch existing Connect data or registration' }
}
if (((Test-Path -LiteralPath $runKey) -and (Get-Item -LiteralPath $runKey).GetValueNames() -contains 'SOFT.Connect') -or
    [Diagnostics.Process]::GetProcessesByName('soft-connect').Length) {
    throw 'Refusing to test alongside an existing Connect application'
}

function Invoke-SilentPackage([string] $File, [string] $Options) {
    # NSIS requires /D= and _?= last and unquoted, including paths with spaces.
    $info = [Diagnostics.ProcessStartInfo]::new($File, $Options)
    $info.UseShellExecute = $false
    $process = [Diagnostics.Process]::Start($info)
    try {
        if (!$process.WaitForExit(90000)) {
            $process.Kill($true)
            throw 'Silent NSIS operation timed out'
        }
        if ($process.ExitCode -ne 0) { throw "Silent NSIS operation failed ($($process.ExitCode))" }
        if ([Diagnostics.Process]::GetProcessesByName('soft-connect').Length) {
            throw 'Silent operation unexpectedly launched Connect'
        }
    } finally { $process.Dispose() }
}

$id = [guid]::NewGuid().ToString('N')
$root = Join-Path $env:RUNNER_TEMP "Connect smoke $id"
$destination = Join-Path $root 'SOFT.Connect'
$installed = Join-Path $destination 'soft-connect.exe'
$uninstaller = Join-Path $destination 'uninstall.exe'
$markers = @()
$null = New-Item -ItemType Directory -Path $root
try {
    foreach ($profileDir in $profiles) {
        $null = New-Item -ItemType Directory -Path $profileDir
        $markers += Join-Path $profileDir "$id.txt"
        [IO.File]::WriteAllText($markers[-1], $id)
    }

    # No restart or user arguments. Never launch the installed application.
    Invoke-SilentPackage $setup.FullName "/S /NS /D=$destination"
    # tauri-bundler patches the first bundle marker for NSIS and restores the
    # build output afterwards. Reproduce just that change in memory.
    $expected = [IO.File]::ReadAllBytes($app.FullName)
    $offset = [Text.Encoding]::Latin1.GetString($expected).IndexOf('__TAURI_BUNDLE_TYPE_VAR_UNK', [StringComparison]::Ordinal)
    if ($offset -lt 0) { throw 'Tauri bundle marker missing from build output' }
    [Text.Encoding]::ASCII.GetBytes('__TAURI_BUNDLE_TYPE_VAR_NSS').CopyTo($expected, $offset)
    $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($expected))
    if ((Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash -ne $hash) {
        throw 'Installed executable differs from the NSIS build'
    }
    if (!(Test-Path -LiteralPath $uninstaller -PathType Leaf)) { throw 'Missing uninstaller' }
    if ((Get-Item -LiteralPath $uninstallKey).GetValue('UninstallString') -ne ('"{0}"' -f $uninstaller)) {
        throw 'Per-user uninstall command mismatch'
    }
    if ((Get-Item -LiteralPath "$protocol\shell\open\command").GetValue('') -ne ('"{0}" "%1"' -f $installed)) {
        throw 'Per-user protocol registration mismatch'
    }

    # Run a copy synchronously so NSIS can remove the original without a child-process race.
    $copy = Join-Path $root 'remove.exe'
    Copy-Item -LiteralPath $uninstaller -Destination $copy
    Invoke-SilentPackage $copy "/S _?=$destination"
    foreach ($path in @($installed, $uninstaller, $uninstallKey, $protocol)) {
        if (Test-Path -LiteralPath $path) { throw 'Uninstall left application files or registration' }
    }
    foreach ($marker in $markers) {
        if (![IO.File]::Exists($marker) -or [IO.File]::ReadAllText($marker) -cne $id) {
            throw 'Normal uninstall did not preserve the synthetic profile'
        }
    }
} finally {
    # Only delete our own markers and empty profile directories. Never purge app data.
    foreach ($marker in $markers) {
        if ([IO.File]::Exists($marker)) { [IO.File]::Delete($marker) }
        $parent = [IO.Path]::GetDirectoryName($marker)
        if ([IO.Directory]::Exists($parent) -and ![IO.Directory]::GetFileSystemEntries($parent).Length) {
            [IO.Directory]::Delete($parent)
        }
    }
    Remove-Item -LiteralPath $root -Recurse -Force
}
Write-Host 'Silent install, binary, protocol registration, uninstall and profile preservation passed'
