# Builds the portable file and the installer: packaging/package.ps1 -Arch x64|arm64
param([ValidateSet('x64', 'arm64')] [string] $Arch = 'x64', [string] $Out = 'dist')
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$target = @{ x64 = 'x86_64-pc-windows-msvc'; arm64 = 'aarch64-pc-windows-msvc' }[$Arch]
$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -notmatch "^v$([regex]::Escape($version))(-|$)") {
    throw "tag $env:GITHUB_REF_NAME does not match version $version"
}

cargo build --release --locked --package spaceviewer --target $target
if ($LASTEXITCODE) { throw 'the build failed' }

# The build script stages the Windows App SDK next to the executable, among Cargo's own files.
$built = "target/$target/release"
$stage = "target/package/SpaceViewer-$version-$Arch"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage, $Out | Out-Null
Get-ChildItem $built -Force |
    Where-Object { $_.Name -notlike '.*' -and $_.Name -notin 'deps', 'build', 'examples', 'incremental', 'spaceviewer-portable.exe' } |
    Where-Object { $_.Extension -notin '.d', '.pdb', '.rlib', '.lib', '.exp' } |
    Copy-Item -Destination $stage -Recurse
Rename-Item "$stage/spaceviewer.exe" 'SpaceViewer.exe'
Copy-Item packaging/licenses "$stage/licenses" -Recurse
Copy-Item LICENSE "$stage/licenses/SpaceViewer-LICENSE.txt"
# Setup asks for consent to these, because Microsoft's terms require it.
$terms = 'target/package/terms.txt'
@('SpaceViewer is available under the MIT licence. It contains components of the Microsoft Windows App SDK, which come with the terms below.'
    'The "licenses" folder of the installed application has the terms of all components.', ''
    Get-Content packaging/licenses/WindowsAppSDK-LICENSE.txt) | Set-Content $terms -Encoding utf8BOM

$env:SPACEVIEWER_PAYLOAD = (Resolve-Path $stage).Path
cargo build --release --locked --package spaceviewer-portable --target $target
$env:SPACEVIEWER_PAYLOAD = $null
if ($LASTEXITCODE) { throw 'the build of the portable file failed' }
Copy-Item "$built/spaceviewer-portable.exe" "$Out/SpaceViewer-$version-$Arch-portable.exe"

$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (-not (Test-Path $iscc)) { throw 'Inno Setup 6 is required for the installer' }
& $iscc /Qp "/DVersion=$version" "/DArch=$Arch" "/DStage=$((Resolve-Path $stage).Path)" "/DTerms=$((Resolve-Path $terms).Path)" "/O$((Resolve-Path $Out).Path)" packaging/installer.iss
if ($LASTEXITCODE) { throw 'the installer failed' }
Get-ChildItem $Out | Format-Table Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } }
