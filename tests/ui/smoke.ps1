# Drives the real application through UI Automation and saves a screenshot of every step.
# Runs in Windows PowerShell 5.1: powershell -File tests/ui/smoke.ps1 -Exe <path> -Out <folder>
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Out
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing, System.Windows.Forms
Add-Type -ReferencedAssemblies System.Drawing @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class Native {
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, int data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr window, int x, int y, int w, int h, bool repaint);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct DevMode {
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string DeviceName;
        public short SpecVersion, DriverVersion, Size, DriverExtra; public int Fields;
        public int PositionX, PositionY, DisplayOrientation, DisplayFixedOutput;
        public short Color, Duplex, YResolution, TTOption, Collate;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string FormName;
        public short LogPixels; public int BitsPerPel, PelsWidth, PelsHeight, DisplayFlags, DisplayFrequency;
        public int ICMMethod, ICMIntent, MediaType, DitherType, Reserved1, Reserved2, PanningWidth, PanningHeight;
    }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int ChangeDisplaySettings(ref DevMode mode, int flags);
    public static int Resize(int width, int height) {
        var mode = new DevMode(); mode.Size = (short)Marshal.SizeOf(typeof(DevMode));
        mode.PelsWidth = width; mode.PelsHeight = height; mode.Fields = 0x180000;
        return ChangeDisplaySettings(ref mode, 0);
    }
}
'@
[void][Native]::SetProcessDPIAware()
[void][Native]::Resize(1600, 900)
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$script:failures = @()
$script:step = 0
$A = [System.Windows.Automation.AutomationElement]
$Tree = [System.Windows.Automation.TreeScope]

function Shot($name) {
    $script:step++
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen(0, 0, 0, 0, $bitmap.Size)
    $bitmap.Save((Join-Path $Out ('{0:00}-{1}.png' -f $script:step, $name)))
    $graphics.Dispose(); $bitmap.Dispose()
}
function Check($what, [bool] $ok) {
    if ($ok) { Write-Host "ok    $what" }
    else { Write-Host "FAIL  $what"; $script:failures += $what; Shot 'failure' }
}
function Wait-Until([scriptblock] $test, $seconds = 15) {
    $end = (Get-Date).AddSeconds($seconds)
    do {
        try { $value = & $test; if ($value) { return $value } } catch { }
        Start-Sleep -Milliseconds 150
    } while ((Get-Date) -lt $end)
    return $null
}
function Condition($property, $value) {
    New-Object System.Windows.Automation.PropertyCondition $property, $value
}
function Find($id, $seconds = 10) {
    Wait-Until { $script:window.FindFirst($Tree::Descendants, (Condition $A::AutomationIdProperty $id)) } $seconds
}
function Find-Name($name, $seconds = 10, $root = $null) {
    Wait-Until {
        $from = if ($root) { $root } else { $script:window }
        $from.FindFirst($Tree::Descendants, (Condition $A::NameProperty $name))
    } $seconds
}
function Gone($id, $seconds = 10) {
    [bool](Wait-Until { -not $script:window.FindFirst($Tree::Descendants, (Condition $A::AutomationIdProperty $id)) } $seconds)
}
function Text($id) { $item = Find $id 5; if ($item) { $item.Current.Name } }
function Click($element) {
    if (-not $element) { throw 'nothing to click' }
    $pattern = $null
    if ($element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref] $pattern)) { $pattern.Invoke() }
    elseif ($element.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref] $pattern)) { $pattern.Select() }
    elseif ($element.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref] $pattern)) { $pattern.Toggle() }
    elseif ($element.TryGetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern, [ref] $pattern)) { $pattern.Expand() }
    else { throw "cannot click $($element.Current.Name)" }
    Start-Sleep -Milliseconds 250
}
function Mouse($x, $y, $button = '', $times = 1) {
    [void][Native]::SetCursorPos([int]$x, [int]$y); Start-Sleep -Milliseconds 80
    [Native]::mouse_event(1, 1, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 120
    $down, $up = switch ($button) { 'left' { 2, 4 } 'right' { 8, 16 } default { 0, 0 } }
    if ($down) {
        for ($i = 0; $i -lt $times; $i++) {
            [Native]::mouse_event($down, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 30
            [Native]::mouse_event($up, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60
        }
    }
    Start-Sleep -Milliseconds 250
}
function Aside { $b = $script:window.Current.BoundingRectangle; Mouse ($b.X + 400) ($b.Y + 14) }
function Wheel($clicks) { [Native]::mouse_event(0x800, 0, 0, 120 * $clicks, [UIntPtr]::Zero); Start-Sleep -Milliseconds 700 }
function Keys($keys) { [System.Windows.Forms.SendKeys]::SendWait($keys); Start-Sleep -Milliseconds 350 }
function Start-App($arguments, $title) {
    $info = New-Object System.Diagnostics.ProcessStartInfo $Exe
    $info.UseShellExecute = $false
    $info.Arguments = $arguments
    $script:process = [System.Diagnostics.Process]::Start($info)
    $script:window = Wait-Until {
        $script:process.Refresh()
        if ($script:process.HasExited) { throw 'the application exited' }
        $handle = $script:process.MainWindowHandle
        if ($handle -ne 0) { $A::FromHandle($handle) }
    } 40
    if (-not $script:window) { throw "no window appeared (exited: $($script:process.HasExited))" }
    [void][Native]::MoveWindow($script:process.MainWindowHandle, 60, 20, 1400, 820, $true)
    [void][Native]::SetForegroundWindow($script:process.MainWindowHandle)
    Start-Sleep -Milliseconds 800
}
function Stop-App {
    if ($script:process.HasExited) { return }
    [void]$script:process.CloseMainWindow()
    if (-not $script:process.WaitForExit(8000)) { $script:process.Kill(); Check 'the window closes on request' $false }
}

# ---- a folder with known contents ---------------------------------------------------------------
$root = Join-Path $env:RUNNER_TEMP 'Sample files'
if (Test-Path $root) { Remove-Item -Recurse -Force $root }
$plan = [ordered]@{
    'Videos\Holiday 2024.mp4' = 420; 'Videos\Wedding.mkv' = 260; 'Videos\Clips\Drone.mov' = 90; 'Videos\Clips\Cat.mp4' = 45
    'Pictures\Iceland\DSC_0001.jpg' = 24; 'Pictures\Iceland\DSC_0002.jpg' = 22; 'Pictures\Iceland\DSC_0003.png' = 31; 'Pictures\Scan.tiff' = 60
    'Music\Album\01 Intro.flac' = 35; 'Music\Album\02 Main.flac' = 48; 'Music\Live.mp3' = 14
    'Projects\backup.zip' = 180; 'Projects\old\archive.7z' = 95; 'Projects\app\target\app.exe' = 38; 'Projects\app\target\app.pdb' = 72
    'Documents\Report.pdf' = 12; 'Documents\Budget.xlsx' = 5; 'Documents\Notes.txt' = 1; 'Machine.vhdx' = 510
}
foreach ($name in $plan.Keys) {
    $path = Join-Path $root $name
    New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null
    & fsutil file createnew $path ($plan[$name] * 1MB) | Out-Null
}
(Get-Item (Join-Path $root 'Projects\backup.zip')).LastWriteTime = '2019-03-01'
(Get-Item (Join-Path $root 'Videos\Wedding.mkv')).LastWriteTime = '2021-06-01'
$env:SPACEVIEWER_DATA = Join-Path $env:RUNNER_TEMP 'spaceviewer-data'
if (Test-Path $env:SPACEVIEWER_DATA) { Remove-Item -Recurse -Force $env:SPACEVIEWER_DATA }
# A notice about a new version would move everything else.
New-Item -ItemType Directory $env:SPACEVIEWER_DATA | Out-Null
Set-Content (Join-Path $env:SPACEVIEWER_DATA 'settings.json') '{"check_updates":false}' -Encoding ascii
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

try {
    # ---- home -----------------------------------------------------------------------------------
    $env:SPACEVIEWER_PRETEND_VERSION = '1.0.0'
    Start-App ''
    $env:SPACEVIEWER_PRETEND_VERSION = $null
    Check 'home page appears' ([bool](Find 'home-heading' 20))
    Check 'the system drive is listed' ([bool](Find 'drive-C' 15))
    Start-Sleep -Milliseconds 700
    Shot 'home'
    Click (Find 'settings')
    Check 'settings open' ([bool](Find 'theme'))
    Shot 'settings'
    Check 'nothing looks for updates when that is off' (-not (Find 'notice-update' 1))
    Click (Find 'check-updates')
    if ($published) {
        $offer = Find 'notice-update' 45
        Check "a new version is offered ($($offer.Current.Name))" ($offer -and $offer.Current.Name -eq 'Open download page')
    } else {
        Check 'an unfinished release is not offered' ([bool](Wait-Until { (Find 'check-updates').Current.HelpText -like 'Version * is being published*' } 45))
    }
    Shot 'update'
    Keys '{ESC}'
    Check 'Escape closes settings' (Gone 'theme')
    Stop-App

    # ---- a folder from the command line ---------------------------------------------------------
    Start-App "`"$root`""
    $map = Find 'treemap' 30
    Check 'the treemap appears' ([bool]$map)
    [void](Wait-Until { $script:process.Refresh(); $script:process.MainWindowTitle -like '*Sample files - SpaceViewer' } 5)
    $title = $script:process.MainWindowTitle
    Check "the title names the folder ($title, $($script:window.Current.Name))" ($title -like '*Sample files - SpaceViewer')
    Start-Sleep -Milliseconds 900
    Shot 'folder'
    $first = Text 'row-0'
    Check "the largest item leads the contents list ($first)" ($first -like 'Videos, 815 MB*')
    Check "the status bar totals the scan ($(Text 'status-item'))" ((Text 'status-item') -like '1.9* GB in 19 files*')

    $r = $map.Current.BoundingRectangle
    Mouse ($r.X + $r.Width * 0.1) ($r.Y + $r.Height * 0.3)
    Mouse ($r.X + $r.Width * 0.2) ($r.Y + $r.Height * 0.4)
    Start-Sleep -Milliseconds 700
    Shot 'hover'
    Check "hover names the item under the pointer ($(Text 'status-item'))" ((Text 'status-item') -like '*Sample files\*')
    Mouse ($r.X + $r.Width * 0.2) ($r.Y + $r.Height * 0.4) 'left'
    Check "a click shows the details ($(Text 'detail-name'))" ((Text 'detail-name') -eq 'Holiday 2024.mp4')
    Shot 'selected'
    Mouse ($r.X + $r.Width * 0.2) ($r.Y + $r.Height * 0.4) 'right'
    Start-Sleep -Milliseconds 400
    Shot 'context-menu'
    Check 'the context menu opens' ([bool](Find-Name 'Copy path' 5))
    Click (Find-Name 'Copy path' 5)
    $copied = Wait-Until { $text = Get-Clipboard; if ($text -like "$root\*") { $text } } 5
    Check "copy path fills the clipboard ($copied)" ($copied -like "$root\*")

    # Zoom: list, wheel, keyboard, history.
    $row = Find 'row-0'; Click $row; Click (Find 'row-0')
    Check 'choosing a selected folder zooms in' ([bool](Wait-Until { (Text 'row-0') -like 'Holiday 2024.mp4*' } 8))
    Start-Sleep -Milliseconds 500
    Shot 'zoomed'
    Click (Find 'back')
    Check 'Back returns' ([bool](Wait-Until { (Text 'row-0') -like 'Videos*' } 8))
    Mouse ($r.X + $r.Width * 0.2) ($r.Y + $r.Height * 0.4)
    Wheel 1
    Check 'the wheel zooms in' ([bool](Wait-Until { (Text 'row-0') -notlike 'Videos*' } 5))
    Wheel -1
    Check 'the wheel zooms out' ([bool](Wait-Until { (Text 'row-0') -like 'Videos*' } 5))
    Mouse ($r.X + $r.Width * 0.2) ($r.Y + $r.Height * 0.4) 'left' 2
    Check 'a double click zooms in' ([bool](Wait-Until { (Text 'row-0') -notlike 'Videos*' } 5))
    Keys '%{UP}'
    Check 'Alt+Up goes up' ([bool](Wait-Until { (Text 'row-0') -like 'Videos*' } 5))

    # Keyboard.
    Mouse ($r.X + $r.Width * 0.2) ($r.Y + $r.Height * 0.4) 'left'
    $before = Text 'detail-name'
    Keys '{RIGHT}'
    Check "the arrow keys move the selection ($before to $(Text 'detail-name'))" ((Text 'detail-name') -ne $before)

    # Lists and filter. The status bar prefers what is under the pointer.
    Aside
    Click (Find 'tab-largest')
    Check "largest files are listed ($(Text 'row-0'))" ([bool](Wait-Until { (Text 'row-0') -like 'Machine.vhdx, 510 MB*' } 8))
    Shot 'largest'
    Click (Find 'tab-types')
    Check "file types are listed ($(Text 'type-0'))" ([bool](Find 'type-0'))
    Shot 'types'
    Keys '^f'; Keys 'type:video >80mb'
    Check 'the filter finds matching files' ([bool](Wait-Until { (Text 'status-item') -like '3 files match*' } 8))
    Shot 'filtered'
    Keys '{ESC}'
    Check 'Escape clears the filter' ([bool](Wait-Until { (Text 'status-item') -notlike '*match*' } 8))

    # Colours.
    Click (Find 'view-options')
    Start-Sleep -Milliseconds 500
    Shot 'view-options'
    $age = Wait-Until { $A::RootElement.FindFirst($Tree::Descendants, (Condition $A::NameProperty 'Last change')) }
    Click $age; Keys '{ESC}'
    Start-Sleep -Milliseconds 400
    Shot 'by-age'

    # Deleting.
    Click (Find 'tab-contents')
    $documents = Wait-Until { 0..8 | ForEach-Object { Find "row-$_" 1 } | Where-Object { $_.Current.Name -like 'Machine.vhdx*' } | Select-Object -First 1 }
    Click $documents
    Click (Find 'detail-recycle')
    Start-Sleep -Milliseconds 700
    Shot 'confirm'
    $cancel = Find-Name 'Cancel' 5
    Click $cancel
    Start-Sleep -Milliseconds 500
    Check 'Cancel keeps the file' (Test-Path (Join-Path $root 'Machine.vhdx'))
    Click (Find 'detail-recycle')
    Start-Sleep -Milliseconds 700
    Click (Find-Name 'Move to Recycle Bin' 5)
    Check 'the file is recycled' ([bool](Wait-Until { -not (Test-Path (Join-Path $root 'Machine.vhdx')) } 20))
    Check 'the totals follow' ([bool](Wait-Until { (Text 'status-item') -like '1.4* GB in 18 files*' } 10))
    Shot 'after-recycle'
    Click (Wait-Until { 0..8 | ForEach-Object { Find "row-$_" 1 } | Where-Object { $_.Current.Name -like 'Documents*' } | Select-Object -First 1 })
    Click (Wait-Until { 0..8 | ForEach-Object { Find "row-$_" 1 } | Where-Object { $_.Current.Name -like 'Documents*' } | Select-Object -First 1 })
    Click (Wait-Until { 0..8 | ForEach-Object { Find "row-$_" 1 } | Where-Object { $_.Current.Name -like 'Notes.txt*' } | Select-Object -First 1 })
    $pane = Find 'details'
    Check 'both ways to delete fit into the side pane' ($pane -and (Find 'detail-delete').Current.BoundingRectangle.Right -lt $pane.Current.BoundingRectangle.Right)
    foreach ($button in 'CloseButton', 'PrimaryButton') {
        Click (Find 'detail-delete')
        Start-Sleep -Milliseconds 700
        if ($button -eq 'CloseButton') { Shot 'confirm-permanent' }
        Click (Find $button 5)
        Start-Sleep -Milliseconds 500
        if ($button -eq 'CloseButton') { Check 'Cancel keeps the file from permanent deletion' (Test-Path (Join-Path $root 'Documents\Notes.txt')) }
    }
    Check 'the file is deleted' ([bool](Wait-Until { -not (Test-Path (Join-Path $root 'Documents\Notes.txt')) } 20))
    $bin = (New-Object -ComObject Shell.Application).Namespace(10).Items() | ForEach-Object { $_.Name }
    Check "only the recycled file is in the Recycle Bin ($bin)" (($bin -like 'Machine*') -and -not ($bin -like 'Notes*'))
    Click (Find 'back')

    # Rescan notices outside changes.
    Remove-Item -Recurse -Force (Join-Path $root 'Projects')
    # Closing its progress window, the shell takes a moment to give the focus back.
    Check 'the window is active again' ([bool](Wait-Until { [Native]::GetForegroundWindow() -eq $script:process.MainWindowHandle } 10))
    Keys '{F5}'
    Check 'F5 picks up outside changes' ([bool](Wait-Until { (Text 'status-item') -like '*in 13 files*' } 10))

    # A small window.
    [void][Native]::MoveWindow($script:process.MainWindowHandle, 60, 20, 660, 520, $true)
    Start-Sleep -Milliseconds 900
    Shot 'small'
    Check 'the treemap stays visible in a small window' ((Find 'treemap').Current.BoundingRectangle.Width -gt 200)
    [void][Native]::MoveWindow($script:process.MainWindowHandle, 60, 20, 1400, 820, $true)
    Start-Sleep -Milliseconds 500

    # Dark theme.
    Click (Find 'settings')
    $theme = Find 'theme'
    $theme.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
    Start-Sleep -Milliseconds 400
    Click (Wait-Until { $A::RootElement.FindFirst($Tree::Descendants, (Condition $A::NameProperty 'Dark')) })
    Start-Sleep -Milliseconds 500
    Shot 'settings-dark'
    Keys '{ESC}'; Start-Sleep -Milliseconds 700
    Shot 'dark'
    Stop-App
    Check 'settings are saved' ((Get-Content (Join-Path $env:SPACEVIEWER_DATA 'settings.json') -Raw) -match '"dark"')

    # ---- a share has no Recycle Bin: nothing may be lost there ------------------------------------
    $share = '\\localhost\' + $root.Substring(0, 1) + '$' + $root.Substring(2)
    Start-App "`"$share`""
    Check 'a network folder is scanned' ([bool](Find 'treemap' 30))
    Click (Wait-Until { 0..8 | ForEach-Object { Find "row-$_" 1 } | Where-Object { $_.Current.Name -like 'Pictures*' } | Select-Object -First 1 })
    Click (Find 'detail-recycle')
    Start-Sleep -Milliseconds 700
    Click (Find-Name 'Move to Recycle Bin' 5)
    Check 'recycling on a share is refused' ([bool](Find-Name 'Pictures was not deleted' 15))
    Check 'nothing on the share was deleted' ((Get-ChildItem -Recurse -File (Join-Path $root 'Pictures')).Count -eq 4)
    Shot 'share'
    Stop-App

    # ---- a large folder, read folder by folder ----------------------------------------------------
    Start-App "`"$env:SystemRoot`""
    # How long this takes depends on the drive, so only a scan that gets nowhere has failed.
    $last = ''
    for ($i = 0; $i -lt 40 -and -not ($map = Find 'treemap' 15); $i++) {
        $now = Text 'scan-progress'
        Write-Host "      $now"
        if ($now -and $now -eq $last) { break }
        $last = $now
    }
    Check 'the Windows folder is scanned' ([bool]$map)
    Write-Host "      $(Text 'status-item'); $(Text 'status-scan')"
    Stop-App

    # ---- a whole drive --------------------------------------------------------------------------
    Start-App ''
    Check 'the recent folder is offered' ([bool](Find-Name $root 15))
    Shot 'home-dark'
    Click (Find 'drive-C' 15)
    Start-Sleep -Milliseconds 700
    Shot 'scanning'
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    Check 'the drive scan finishes' ([bool](Find 'treemap' 180))
    Write-Host "      after $([int]$clock.Elapsed.TotalSeconds) s: $(Text 'status-item'); $(Text 'status-scan')"
    Start-Sleep -Seconds 2
    Shot 'drive'
    Click (Find 'view-options')
    Click (Wait-Until { $A::RootElement.FindFirst($Tree::Descendants, (Condition $A::NameProperty 'Kind of file')) })
    Keys '{ESC}'
    Start-Sleep -Milliseconds 500
    Shot 'drive-by-kind'
    $map = Find 'treemap'
    $r = $map.Current.BoundingRectangle
    Mouse ($r.X + $r.Width * 0.3) ($r.Y + $r.Height * 0.3)
    Wheel 1; Wheel 1
    Start-Sleep -Milliseconds 600
    Shot 'drive-zoomed'
    $script:process.Refresh()
    Write-Host "      working set $([int]($script:process.WorkingSet64 / 1MB)) MB"
    Stop-App
}
catch {
    Write-Host "ERROR $($_ | Out-String)$($_.ScriptStackTrace)"
    Shot 'error'
    $script:failures += "script error: $_"
    if ($script:process -and -not $script:process.HasExited) { $script:process.Kill() }
}
if ($script:failures.Count) {
    Write-Host "`n$($script:failures.Count) check(s) failed:"
    $script:failures | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host "`nAll checks passed."
