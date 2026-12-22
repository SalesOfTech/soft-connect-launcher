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
$senderKey = 'HKCU:\Software\Classes\AppUserModelId\tech.salesof.connect'
$startLink = Join-Path ([Environment]::GetFolderPath('Programs')) 'SOFT.Connect.lnk'
$desktopLink = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'SOFT.Connect.lnk'
$existing = $profiles + @(
    "$env:LOCALAPPDATA\SOFT.Connect", $uninstallKey, $protocol, $senderKey, $startLink, $desktopLink,
    'HKCU:\Software\salesof\SOFT.Connect', 'HKCU:\Software\SalesOfTech\SOFT.Connect',
    'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SOFT.Connect',
    'HKLM:\Software\Classes\softconnect', 'HKLM:\Software\Classes\AppUserModelId\tech.salesof.connect'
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
$icon = Join-Path $destination 'soft-connect-notification.png'
$sourceIcon = Join-Path $PSScriptRoot '..\icons\128x128.png'
$copy = Join-Path $root 'remove.exe'

function Assert-Sender([bool] $Shortcuts) {
    $key = Get-Item -LiteralPath $senderKey
    try {
        if ($key.GetValue('DisplayName') -cne 'SOFT.Connect' -or
            $key.GetValue('IconUri') -ne $icon -or
            $key.GetValueKind('ShowInSettings') -ne 'DWord' -or $key.GetValue('ShowInSettings') -ne 1 -or
            (Get-FileHash -LiteralPath $icon).Hash -ne (Get-FileHash -LiteralPath $sourceIcon).Hash) {
            throw 'Notification sender metadata or packaged icon mismatch'
        }
    } finally { $key.Close() }
    foreach ($path in @($startLink, $desktopLink)) {
        if ((Test-Path -LiteralPath $path -PathType Leaf) -ne $Shortcuts) {
            throw 'Unexpected shortcut state for the requested install mode'
        }
        if ($Shortcuts) {
            $link = (New-Object -ComObject WScript.Shell).CreateShortcut($path)
            $folder = (New-Object -ComObject Shell.Application).NameSpace([IO.Path]::GetDirectoryName($path))
            $item = $folder.ParseName([IO.Path]::GetFileName($path))
            if ($link.TargetPath -ne $installed -or $item.ExtendedProperty('System.AppUserModel.ID') -cne 'tech.salesof.connect') {
                throw 'Shortcut target or notification AppUserModelID mismatch'
            }
        }
    }
}

function Invoke-Removal {
    # Run a copy synchronously so NSIS can remove the original without a child-process race.
    Copy-Item -LiteralPath $uninstaller -Destination $copy -Force
    Invoke-SilentPackage $copy "/S _?=$destination"
    foreach ($path in @($installed, $uninstaller, $uninstallKey, $protocol, $senderKey, $icon, $startLink, $desktopLink)) {
        if (Test-Path -LiteralPath $path) { throw 'Uninstall left application files, shortcuts or registration' }
    }
    foreach ($marker in $markers) {
        if (![IO.File]::Exists($marker) -or [IO.File]::ReadAllText($marker) -cne $id) {
            throw 'Normal uninstall did not preserve the synthetic profile'
        }
    }
}

# Windows PowerShell includes the WinRT projection. Probe the actual installed
# sender on this disposable machine without opening Connect or using an account.
function Test-InstalledToast {
    $probe = @'
$ErrorActionPreference = 'Stop'
$sender = 'tech.salesof.connect'
$stage = 'projection'
$toast = $null
try {
    $null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
    $null = [Windows.UI.Notifications.ToastNotification, Windows.UI.Notifications, ContentType = WindowsRuntime]
    $null = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]
    $stage = 'sender'
    $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($sender)
    $stage = 'setting'
    try { $state = $notifier.Setting.ToString() }
    catch {
        if ($_.Exception.GetBaseException().HResult -ne -2147023728) { throw }
        $state = 'MissingRow'
    }
    Write-Output "WinRT installed sender setting = $state"
    if ($state -notin 'Enabled', 'MissingRow') { exit 0 }
    $stage = 'document'
    $doc = [Windows.Data.Xml.Dom.XmlDocument]::new()
    $doc.LoadXml('<toast><visual><binding template=''ToastGeneric''><text>SOFT.Connect</text><text>Installer check</text></binding></visual><audio silent=''true''/></toast>')
    $toast = [Windows.UI.Notifications.ToastNotification]::new($doc)
    $toast.Tag = 'install-test'
    $stage = 'show'
    $notifier.Show($toast)
    Write-Output 'WinRT installed sender Show returned successfully'
    Start-Sleep -Milliseconds 800
    $stage = 'history'
    $history = [Windows.UI.Notifications.ToastNotificationManager]::History
    $seen = @($history.GetHistory($sender) | Where-Object Tag -eq 'install-test').Count
    Write-Output "WinRT matching history items = $seen"
} catch {
    $hr = '{0:X8}' -f $_.Exception.GetBaseException().HResult
    Write-Output "WinRT installed sender probe stopped at $stage HRESULT=$hr"
    if ($stage -eq 'projection' -or $stage -eq 'document') { exit 1 }
    # Hosted Windows Server can lack a user notification platform.
    if ($hr -notin '803E0105', '80070422', '800706BA', '80070424') { exit 1 }
} finally {
    if ($toast) {
        try { $notifier.Hide($toast) } catch {}
    }
}
'@
    & powershell.exe -NoProfile -NonInteractive -Command $probe
    if ($LASTEXITCODE) { throw 'Installed Windows notification probe failed' }
}

$markers = @()
$null = New-Item -ItemType Directory -Path $root
try {
    foreach ($profileDir in $profiles) {
        $null = New-Item -ItemType Directory -Path $profileDir
        $markers += Join-Path $profileDir "$id.txt"
        [IO.File]::WriteAllText($markers[-1], $id)
    }

    # No restart or user arguments. Never launch the installed application.
    Invoke-SilentPackage $setup.FullName "/S /D=$destination"
    Assert-Sender $true
    Test-InstalledToast
    # Simulate an older installation with shortcuts but no sender metadata.
    # Preflight rejects existing registrations and Assert-Sender verified ownership.
    Remove-Item -LiteralPath $senderKey
    Invoke-SilentPackage $setup.FullName "/S /UPDATE /D=$destination"
    Assert-Sender $true
    Invoke-Removal

    Invoke-SilentPackage $setup.FullName "/S /NS /D=$destination"
    Assert-Sender $false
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

    Invoke-Removal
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
Write-Host 'Silent install, update, no-shortcut mode, sender, binary, protocol, uninstall and profile preservation passed'
