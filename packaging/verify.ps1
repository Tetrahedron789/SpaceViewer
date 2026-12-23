# Installs the package, starts it from a clean PATH, and removes it again.
$ErrorActionPreference = 'Stop'
$setup = (Get-ChildItem dist/*-setup.exe | Select-Object -First 1).FullName
$folder = Join-Path $env:RUNNER_TEMP 'Installed SpaceViewer'
# A folder that already holds files of something else.
New-Item -ItemType Directory -Force $folder | Out-Null
Set-Content "$folder\other.dll" 'not ours'
$run = Start-Process $setup "/VERYSILENT /SUPPRESSMSGBOXES /CURRENTUSER /DIR=`"$folder`"" -PassThru -Wait
if ($run.ExitCode) { throw "setup returned $($run.ExitCode)" }
foreach ($name in 'SpaceViewer', 'WindowsAppSDK') {
    if (-not (Test-Path "$folder\licenses\$name-LICENSE.txt")) { throw "the licence of $name is missing" }
}
$menu = (Get-Item 'HKCU:\Software\Classes\Directory\shell\SpaceViewer\command').GetValue('')
if ($menu -ne "`"$folder\SpaceViewer.exe`" `"%1`"") { throw "unexpected Explorer command: $menu" }

$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
$env:SPACEVIEWER_DATA = Join-Path $env:RUNNER_TEMP 'installed-data'
$app = Start-Process "$folder\SpaceViewer.exe" "`"$env:SystemRoot\Fonts.`"" -PassThru
$title = ''
for ($i = 0; $i -lt 60 -and $title -notlike '*Fonts - SpaceViewer'; $i++) {
    Start-Sleep -Milliseconds 500; $app.Refresh()
    if ($app.HasExited) { throw "the application exited with $($app.ExitCode)" }
    $title = $app.MainWindowTitle
}
if ($title -notlike '*Fonts - SpaceViewer') { throw "unexpected window title: $title" }
Write-Host "started: $title"
# Everything must come from the package or from Windows itself.
$foreign = $app.Modules | Where-Object { $_.FileName -notlike "$folder\*" -and $_.FileName -notlike "$env:SystemRoot\*" }
$runtime = $app.Modules | Where-Object { $_.ModuleName -match '^(vcruntime|msvcp)140' }
Write-Host "C++ runtime in use: $(($runtime.FileName | Select-Object -Unique) -join ', ')"
if ($foreign) { throw "loaded from elsewhere: $($foreign.FileName -join ', ')" }
[void]$app.CloseMainWindow()
if (-not $app.WaitForExit(10000)) { $app.Kill(); throw 'the application did not close' }

# What the latest release offers, or nothing while its files are being made.
$published = ''
for ($i = 1; $i -le 4; $i++) {
    try {
        $answer = Invoke-WebRequest 'https://github.com/Tetrahedron789/SpaceViewer/releases/latest/download/SHA256SUMS.txt' -UseBasicParsing
        $published = if ($answer.Content -is [byte[]]) { [Text.Encoding]::ASCII.GetString($answer.Content) } else { $answer.Content }
        break
    } catch {
        if ([int]$_.Exception.Response.StatusCode -eq 404) { Write-Host 'the latest release has no files yet'; break }
        if ($i -eq 4) { throw }
        Start-Sleep -Seconds 5
    }
}

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
function Running($path) { Get-Process SpaceViewer -ErrorAction SilentlyContinue | Where-Object { $_.Path -like $path } }
function Close-App($app) {
    [void]$app.CloseMainWindow()
    if (-not $app.WaitForExit(10000)) { $app.Kill(); throw 'the application did not close' }
}
# Waits for the application at this path to show its window.
function Opened($path) {
    for ($i = 0; $i -lt 120; $i++) {
        $app = Running $path | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
        if ($app) { return $app }
        Start-Sleep -Milliseconds 500
    }
    throw "$path did not open"
}
# An older version finds the latest release by itself, and installs it at the press of a button:
# $start is the program to start, $runs the path of what then runs.
function Test-Update($start, $runs, $package) {
    $offer = [regex]::Match($published, "SpaceViewer-(\d+\.\d+\.\d+)-$arch-$package\.exe")
    if (-not $offer.Success) { Write-Host "no published $package to update to"; return }
    $before = (Get-FileHash $start).Hash
    if (Test-Path "$env:SPACEVIEWER_DATA\settings.json") { Remove-Item "$env:SPACEVIEWER_DATA\settings.json" }
    $env:SPACEVIEWER_PRETEND_VERSION = '1.0.0'
    Start-Process $start
    $app = Opened $runs
    $env:SPACEVIEWER_PRETEND_VERSION = $null
    $automation = [System.Windows.Automation.AutomationElement]
    $condition = New-Object System.Windows.Automation.PropertyCondition $automation::AutomationIdProperty, 'notice-update'
    $button = $null
    for ($i = 0; $i -lt 90 -and -not $button; $i++) {
        Start-Sleep -Milliseconds 500; $app.Refresh()
        if ($app.HasExited) { throw "the application exited with $($app.ExitCode)" }
        $button = $automation::FromHandle($app.MainWindowHandle).FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
    }
    if (-not $button) { throw 'no update was offered' }
    if ($button.Current.Name -ne 'Update') { throw "this copy cannot be updated: $($button.Current.Name)" }
    $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    if (-not $app.WaitForExit(120000)) { throw 'the application did not close for the update' }
    for ($i = 0; $i -lt 240; $i++) {
        Start-Sleep -Milliseconds 500
        $setups = Get-Process SpaceViewer-*-setup* -ErrorAction SilentlyContinue
        if (-not $setups -and (Get-FileHash $start -ErrorAction SilentlyContinue).Hash -notin $null, $before) { break }
    }
    if ((Get-FileHash $start).Hash -eq $before) { throw 'the update was not installed' }
    Write-Host "updated to the published $($offer.Value)"
    # Setup programs before 1.1.0 did not know how to open it again, and 1.1.0 only opens on Windows 11.
    if ($offer.Groups[1].Value -eq '1.1.0' -and [Environment]::OSVersion.Version.Build -lt 22000) {
        Start-Sleep -Seconds 5
        Running $runs | Stop-Process -Force
    } elseif ([version]$offer.Groups[1].Value -ge [version]'1.1.0') { Close-App (Opened $runs) }
}
$arch = [regex]::Match($setup, '-(x64|arm64)-').Groups[1].Value
Test-Update "$folder\SpaceViewer.exe" "$folder\SpaceViewer.exe" 'setup'

# Setup opens the application again if the application asked for the update.
$run = Start-Process $setup '/SILENT /NORESTART /CURRENTUSER /RELAUNCH=1' -PassThru -Wait:$false
if (-not $run.WaitForExit(120000)) { throw 'setup is still running' }
if ($run.ExitCode) { throw "setup returned $($run.ExitCode)" }
Close-App (Opened "$folder\SpaceViewer.exe")
Write-Host 'opened again after the update'

$run = Start-Process (Join-Path $folder 'unins000.exe') '/VERYSILENT /SUPPRESSMSGBOXES' -PassThru -Wait
for ($i = 0; $i -lt 20 -and (Test-Path "$folder\SpaceViewer.exe"); $i++) { Start-Sleep -Milliseconds 500 }
if (Test-Path "$folder\SpaceViewer.exe") { throw 'the application was not removed' }
if (Test-Path 'HKCU:\Software\Classes\Directory\shell\SpaceViewer') { throw 'the Explorer menu entry was left behind' }
if (-not (Test-Path "$folder\other.dll")) { throw 'a file of something else was deleted' }
# Setup again without the menu entry removes it.
foreach ($tasks in 'explorer', '') {
    $run = Start-Process $setup "/VERYSILENT /SUPPRESSMSGBOXES /CURRENTUSER /DIR=`"$folder`" /TASKS=`"$tasks`"" -PassThru -Wait
    if ($run.ExitCode) { throw "setup returned $($run.ExitCode)" }
    if ((Test-Path 'HKCU:\Software\Classes\Directory\shell\SpaceViewer') -ne [bool]$tasks) { throw "wrong menu entry with tasks '$tasks'" }
}
Start-Process (Join-Path $folder 'unins000.exe') '/VERYSILENT /SUPPRESSMSGBOXES' -Wait
Write-Host 'installed, started and removed'

# The single file needs nothing beside it, and leaves nothing there.
$alone = Join-Path $env:RUNNER_TEMP 'Single file'
New-Item -ItemType Directory -Force $alone | Out-Null
$file = "$alone\My SpaceViewer.exe"
$built = (Get-ChildItem dist/*-portable.exe | Select-Object -First 1).FullName
Copy-Item $built $file
$unpacked = "$env:SPACEVIEWER_DATA\portable"
New-Item -ItemType Directory -Force "$unpacked\0.9.0-0123456789abcdef" | Out-Null
Set-Content "$unpacked\0.9.0-0123456789abcdef\SpaceViewer.exe" 'an older version'
foreach ($attempt in 'first', 'second') {
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    Start-Process $file "`"$env:SystemRoot\Fonts.`""
    $app = Opened "$unpacked\*\SpaceViewer.exe"
    for ($i = 0; $i -lt 60 -and $app.MainWindowTitle -notlike '*Fonts - SpaceViewer'; $i++) { Start-Sleep -Milliseconds 200; $app.Refresh() }
    if ($app.MainWindowTitle -notlike '*Fonts - SpaceViewer') { throw "unexpected window title: $($app.MainWindowTitle)" }
    Write-Host "the single file opened the $attempt time after $([math]::Round($clock.Elapsed.TotalSeconds, 1)) s"
    if (Get-Process 'My SpaceViewer' -ErrorAction SilentlyContinue | Where-Object { -not $_.WaitForExit(5000) }) { throw 'the single file keeps running' }
    Close-App $app
}
if (Test-Path "$unpacked\0.9.0-0123456789abcdef") { throw 'an older version was left behind' }
if (@(Get-ChildItem $unpacked).Count -ne 1) { throw 'more than one version is unpacked' }
if (-not (Test-Path "$unpacked\*\licenses\WindowsAppSDK-LICENSE.txt")) { throw 'the licences are missing' }
Test-Update $file "$unpacked\*\SpaceViewer.exe" 'portable'
Copy-Item $built $file
# Where it cannot unpack to the usual place, it does so beside itself.
Remove-Item -Recurse -Force $env:SPACEVIEWER_DATA
Set-Content $env:SPACEVIEWER_DATA 'a file in the way'
Start-Process $file
Close-App (Opened "$alone\SpaceViewer files\*\SpaceViewer.exe")
Write-Host 'the single file works'
