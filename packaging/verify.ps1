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
