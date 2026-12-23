# Builds the portable zip and the installer: packaging/package.ps1 -Arch x64|arm64
param([ValidateSet('x64', 'arm64')] [string] $Arch = 'x64', [string] $Out = 'dist')
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$target = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }[$Arch]
$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value

cargo build --release --locked --package spaceviewer --target $target
if ($LASTEXITCODE) { throw 'the build failed' }

# The build script stages the Windows App SDK next to the executable, among Cargo's own files.
$built = "target/$target/release"
$stage = "target/package/SpaceViewer-$version-$Arch"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage, $Out | Out-Null
Get-ChildItem $built -Force |
    Where-Object { $_.Name -notin 'deps', 'build', 'examples', 'incremental', '.fingerprint' } |
    Where-Object { $_.Extension -notin '.d', '.pdb', '.rlib', '.lib', '.exp', '.cargo-lock' } |
    Copy-Item -Destination $stage -Recurse
Rename-Item "$stage/spaceviewer.exe" 'SpaceViewer.exe'
(Get-Content README.md) -notmatch '^!\[' | Set-Content "$stage/README.md"

$zip = "$Out/SpaceViewer-$version-$Arch-portable.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive $stage $zip -CompressionLevel Optimal

$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) { throw 'Inno Setup 6 is required for the installer' }
& $iscc /Qp "/DVersion=$version" "/DArch=$Arch" "/DStage=$((Resolve-Path $stage).Path)" "/O$((Resolve-Path $Out).Path)" packaging/installer.iss
if ($LASTEXITCODE) { throw 'the installer failed' }
Get-ChildItem $Out | Format-Table Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } }
