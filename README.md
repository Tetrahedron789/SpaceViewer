# SpaceViewer

A modern replacement for SpaceMonger: it shows what fills a drive or folder as a treemap, in which
the area of every rectangle is the space the file or folder takes up. Written in Rust with a native
WinUI 3 interface.

![SpaceViewer showing a folder](docs/screenshot.png)

## Install

Every CI run attaches two packages per architecture (x64 and Arm64):

- `SpaceViewer-<version>-<arch>-setup.exe` installs for the current user, or for everyone if you
  choose so. It can add "Open in SpaceViewer" to the menu of folders and drives.
- `SpaceViewer-<version>-<arch>-portable.zip` runs from any folder.

Both contain everything they need. Windows 10 version 1809 or later is required.
The packages are not code-signed, so SmartScreen may ask for confirmation on the first start.

## Use

Pick a drive, choose or drop a folder, or start `SpaceViewer.exe <folder>`.

| | |
|---|---|
| Zoom in | Double-click, wheel up, or Enter |
| Zoom out | Wheel down, Backspace, or Alt+Up |
| Back and forward | Alt+Left, Alt+Right |
| Move between items | Arrow keys |
| Actions on an item | Right-click |
| Move to the Recycle Bin, delete permanently | Delete, Shift+Delete |
| Filter | Ctrl+F |
| Choose a folder | Ctrl+O |
| Scan the current folder again | F5 |

The filter dims everything that does not match. Terms are combined with spaces, and `-` excludes:

| Filter | Finds |
|---|---|
| `report` | names that contain "report" |
| `*.iso` | names that match the pattern |
| `ext:mp4,mkv` | extensions |
| `>100mb`, `<4kb` | sizes |
| `type:video` | kinds of file |
| `older:1y`, `newer:30d` | time since the last change |

### Fast scans

When SpaceViewer runs as administrator, it reads the file table of NTFS drives directly. This takes
seconds for a whole drive and includes folders that Windows otherwise keeps closed. Everything else
is scanned folder by folder with several threads, which needs no special rights.
The first such scan after a restart can take minutes on a drive with a million files.

### What the numbers mean

"Size on disk" is the space that is really allocated: compressed, sparse and online-only files count
with what they occupy, and a file with several hard links counts once. "System and unreadable" is
space that the drive reports as used but that no visible file accounts for.

Settings are stored in `%LOCALAPPDATA%\SpaceViewer\settings.json`.

## Build

You need Windows, Rust (rustup picks the right version), and the Visual Studio C++ build tools with a Windows SDK.
The build downloads the Windows App SDK runtime from NuGet.

```
cargo run --release
cargo test --workspace --all-features
```

`packaging/package.ps1` creates the zip and the installer and needs [Inno Setup 6](https://jrsoftware.org/isinfo.php).
`tests/ui/smoke.ps1` drives the built application through UI Automation; it takes over mouse and
keyboard while it runs.

| Path | Contents |
|---|---|
| `crates/core` | Scan engines, tree model, treemap layout, filter, statistics. Builds and tests on any OS. |
| `crates/app` | The WinUI application and everything that calls Windows. |

`windows-reactor` and its companions come from a fixed commit of Microsoft's
[windows-rs](https://github.com/microsoft/windows-rs) repository, because the published version does
not deliver mouse wheel input yet.
