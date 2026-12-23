# Runs inside the virtual machine after the first sign-in, from the disc that carries it.
$ErrorActionPreference = 'Stop'
$work = 'C:\test'
$env:RUNNER_TEMP = "$work\temp"
New-Item -ItemType Directory -Force "$work\shots", $env:RUNNER_TEMP | Out-Null
function Send($file, $name) { Invoke-WebRequest "http://10.0.2.2:8000/$name" -Method Put -InFile $file -UseBasicParsing | Out-Null }
$code = 1
Start-Transcript "$work\log.txt" | Out-Null
try {
    Write-Host "Windows $([Environment]::OSVersion.Version)"
    Add-Type -AssemblyName System.Drawing, System.Windows.Forms
    # Server Manager would open in front of the application.
    Get-Process ServerManager -ErrorAction SilentlyContinue | Stop-Process -Force
    $run = Start-Process "$PSScriptRoot\setup.exe" '/VERYSILENT /SUPPRESSMSGBOXES /ALLUSERS' -PassThru -Wait
    if ($run.ExitCode) { throw "setup returned $($run.ExitCode)" }
    Copy-Item "$PSScriptRoot\portable.exe" "$work\portable.exe"
    foreach ($program in "$env:ProgramFiles\SpaceViewer\SpaceViewer.exe", "$work\portable.exe") {
        Start-Process $program "`"$env:SystemRoot\Fonts.`""
        $title = ''
        for ($i = 0; $i -lt 120 -and $title -notlike '*Fonts - SpaceViewer'; $i++) {
            Start-Sleep -Milliseconds 500
            $app = Get-Process SpaceViewer -ErrorAction SilentlyContinue | Select-Object -First 1
            $title = if ($app) { $app.MainWindowTitle }
        }
        $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        $bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
        [System.Drawing.Graphics]::FromImage($bitmap).CopyFromScreen(0, 0, 0, 0, $bitmap.Size)
        $bitmap.Save("$work\shots\00-$([IO.Path]::GetFileNameWithoutExtension($program)).png")
        if ($title -notlike '*Fonts - SpaceViewer') { throw "$program did not open: '$title'" }
        Write-Host "$program opened from $($app.Path)"
        [void]$app.CloseMainWindow()
        if (-not $app.WaitForExit(10000)) { throw 'the application did not close' }
    }
    # A copy that is neither installed nor the single file, as the test expects.
    Copy-Item -Recurse "$env:ProgramFiles\SpaceViewer" "$work\copy"
    Remove-Item "$work\copy\unins*"
    & powershell -ExecutionPolicy Bypass -File "$PSScriptRoot\smoke.ps1" -Exe "$work\copy\SpaceViewer.exe" -Out "$work\shots"
    $code = $LASTEXITCODE
} catch {
    Write-Host "ERROR $($_ | Out-String)$($_.ScriptStackTrace)"
    Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Level = 1, 2 } -MaxEvents 5 -ErrorAction SilentlyContinue | ForEach-Object { Write-Host $_.Message }
}
Stop-Transcript | Out-Null
Get-ChildItem "$work\shots\*.png" | ForEach-Object { Send $_.FullName $_.Name }
Send "$work\log.txt" 'log.txt'
Set-Content "$work\exit-code" $code
Send "$work\exit-code" 'exit-code'
