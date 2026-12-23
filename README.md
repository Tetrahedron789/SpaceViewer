<div align="center">

<img src="crates/app/assets/icon.png" width="96" alt="">

# SpaceViewer

**See what is filling your drive.**

A fast, native disk space viewer for Windows 10 and 11, and a modern replacement for SpaceMonger.
Written in Rust with a WinUI 3 interface.

[![CI](https://github.com/Tetrahedron789/SpaceViewer/actions/workflows/ci.yml/badge.svg)](https://github.com/Tetrahedron789/SpaceViewer/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/Tetrahedron789/SpaceViewer)](https://github.com/Tetrahedron789/SpaceViewer/releases/latest)

[Download](#download) · [Using it](#using-it) · [Filter](#filter) · [Building](#building)

![A folder shown as a treemap, with its contents listed beside it](docs/screenshot.png)

</div>

SpaceViewer draws a drive or folder as a treemap: every file and folder is a rectangle, and the
area of the rectangle is the space it takes up. Large things are large on screen, so what is worth
cleaning up stands out at once. Items too small to draw are combined into one grey block such as
"120 smaller"; zoom in to see them.

## Features

- **Whole drives in seconds.** Run as administrator, it reads the NTFS file table directly. In the
  automated tests, a drive with 1.24 million files takes about 9 seconds.
- **Zoomable treemap** that you can explore with the mouse wheel, double-clicks or the keyboard.
  Free space and space that no visible file accounts for are shown too.
- **Three ways to colour it:** by kind of file, by time since the last change, or by folder depth
  as SpaceMonger did.
- **Filter as you type** by name, extension, kind, size and age. Everything else is dimmed.
- **Side pane** with the contents of the current folder, its 500 largest files, and totals for
  every file type.
- **Clean up in place.** Open, show in File Explorer, copy the path, and either move to the Recycle
  Bin or delete permanently. The picture updates without a new scan.
- **Careful with your files.** Permanent deletion always asks. Windows itself, whole drives and what
  the computer needs to start cannot be deleted from here.
- **Honest numbers.** Compressed, sparse and online-only files count with the space they really
  occupy, and on NTFS drives, files with several hard links count once.
- **Stays up to date.** Tells you about a new version and installs it at the press of a button.
- **CSV export** of the current folder with everything in it.
- **Native look:** light and dark theme, follows the Windows setting.

| A whole drive, coloured by last change | Filtered to videos over 80 MB |
|---|---|
| ![A whole drive in the dark theme](docs/drive.png) | ![Only matching files stay highlighted](docs/filter.png) |

## Download

Get the [latest release](https://github.com/Tetrahedron789/SpaceViewer/releases/latest):

| Your PC | Installer | Portable |
|---|---|---|
| Most PCs (Intel, AMD) | `SpaceViewer-…-x64-setup.exe` | `SpaceViewer-…-x64-portable.exe` |
| Windows on Arm | `SpaceViewer-…-arm64-setup.exe` | `SpaceViewer-…-arm64-portable.exe` |

The **installer** works without administrator rights, for you alone, or for everyone on the PC if you
choose so. It can add "Open in SpaceViewer" to the right-click menu of folders and drives. The
**portable** version is a single file that runs from any folder without being installed.

On its first start, the portable version unpacks itself to `%LOCALAPPDATA%\SpaceViewer\portable`, because
Windows can only load the interface from there. This takes a few seconds and about 65 MB. If there is
no room, it uses a folder `SpaceViewer files` beside itself. To remove SpaceViewer, delete the file and
that folder.

Windows 10 version 1809, Windows Server 2019 (with the desktop) or later is required. Nothing else needs to
be installed.

> [!NOTE]
> The files are not code-signed, so Windows SmartScreen may warn you on the first start. Choose
> **More info**, then **Run anyway**. `SHA256SUMS.txt` in each release lists the checksums.

### Updates

Once a day, SpaceViewer looks for a new version and shows a notice when there is one. **Update** then
downloads the installer, compares it with the checksum in the release, installs it and opens
SpaceViewer again; the portable version replaces its own file. Nothing is downloaded or installed until
you press it, and until then, SpaceViewer looks again at every start. If it was installed for everyone
on the PC, Windows asks for an administrator's approval; if that is declined, SpaceViewer stays closed and
keeps its old version.

Under **Settings**, you can turn the daily check off or check right away. Versions before 1.1.0 cannot
update themselves; install the latest version over them once.

## Using it

Pick a drive on the start page, choose a folder, or drop one onto the window. From a command prompt,
`SpaceViewer.exe <folder>` scans right away.

| To do this | Do that |
|---|---|
| Zoom in | Double-click or wheel up |
| Zoom into the selected folder, or open the selected file | <kbd>Enter</kbd> |
| Zoom out | Wheel down, <kbd>Backspace</kbd>, or <kbd>Alt</kbd>+<kbd>↑</kbd> |
| Back, forward | <kbd>Alt</kbd>+<kbd>←</kbd>, <kbd>Alt</kbd>+<kbd>→</kbd> |
| Move between items | Arrow keys |
| See all actions for an item | Right-click |
| Copy the path | <kbd>Ctrl</kbd>+<kbd>C</kbd> |
| Move to the Recycle Bin | <kbd>Delete</kbd> |
| Delete permanently | <kbd>Shift</kbd>+<kbd>Delete</kbd> |
| Filter | <kbd>Ctrl</kbd>+<kbd>F</kbd>, <kbd>Esc</kbd> to clear |
| Choose another folder | <kbd>Ctrl</kbd>+<kbd>O</kbd> |
| Scan the current folder again | <kbd>F5</kbd> |

<kbd>Enter</kbd>, <kbd>Backspace</kbd>, <kbd>Delete</kbd>, <kbd>Ctrl</kbd>+<kbd>C</kbd> and the arrow keys work
in the treemap; click it first if you were using the side pane. There, right-click an item instead.

Colours, level of detail, size on disk or file size, and free space are under **View**.

### Filter

Terms are separated by spaces, and all of them must match. A minus sign in front excludes.

| Filter | Finds |
|---|---|
| `report` | names that contain "report" |
| `"annual report"` | names that contain the text with its space |
| `*.iso`, `img_????.jpg` | names that match the pattern |
| `ext:mp4,mkv` | files with one of these extensions |
| `>100mb`, `<4kb` | files above or below a size |
| `type:video` | a kind of file: videos, images, audio, documents, archives, `"disk images"`, programs, code, data, system, other |
| `older:1y`, `newer:30d` | files by time since their last change, in `d`, `w`, `m` or `y` |
| `type:video >1gb -older:1y` | large videos changed within the last year |

### Scanning as administrator

| | Normal start | As administrator |
|---|---|---|
| Whole NTFS drives | Folder by folder | From the file table, in seconds |
| Single folders, other drives, network shares | Folder by folder | Folder by folder |
| Folders on this PC that are closed to you | Left out, with a notice | Included |

When SpaceViewer runs as administrator, Windows does not let you drop folders from File Explorer onto
it, and network drives with a letter are usually missing. Choose the folder or its `\\server\share`
path in SpaceViewer instead.

Going folder by folder has to wait for the drive. The first such scan after a restart can take
minutes when there are hundreds of thousands of files; later ones are much faster.

### What the numbers mean

- **Size on disk** is the space that is really allocated. **File size** is the length of the contents.
- **System and unreadable** is space that the drive reports as used but that no visible file accounts
  for, such as restore points and folders that could not be read.
- Sizes are in binary units, as in File Explorer: 1 KB is 1,024 bytes.

### Privacy

SpaceViewer collects nothing. Its only network connection is the [check for updates](#updates), which
asks GitHub for the latest release and sends nothing about you, your PC or your files. As with any
website, GitHub sees your IP address. You can turn the check off in the settings. SpaceViewer contains
components from Microsoft, which have [terms of their own](#third-party-components). Settings and recent folders are
stored in `%LOCALAPPDATA%\SpaceViewer\settings.json`.

## Building

You need Windows, [Rust](https://rustup.rs) (rustup picks the right version by itself), and the
Visual Studio C++ build tools with a Windows SDK. The build downloads the Windows App SDK runtime.

```
cargo run --release
cargo test --workspace --all-features
```

| Path | Contents |
|---|---|
| `crates/core` | Scan engines, tree model, treemap layout, filter and statistics. Builds and tests on any OS. |
| `crates/app` | The WinUI application and everything that calls Windows. |
| `crates/portable` | The portable version: holds the packed application, unpacks it and starts it. |
| `packaging` | `package.ps1` builds the portable file and the installer, using [Inno Setup 6](https://jrsoftware.org/isinfo.php). |
| `tests/ui` | `smoke.ps1` drives the built application. It takes over mouse and keyboard while it runs. |
| `tests/server-2019` | Installs Windows Server 2019 in a virtual machine and runs the same test there. |

The interface uses `windows-reactor` from a fixed commit of Microsoft's
[windows-rs](https://github.com/microsoft/windows-rs), because the published version lacks features
that SpaceViewer needs.

Every pull request and every push to `main` is tested on Windows, including the user interface. Pushing a tag such as
`v1.0.0` runs the same checks and then publishes a release.

## Licence

SpaceViewer is available under the [MIT licence](LICENSE).

### Third-party components

The packages contain the Windows App SDK runtime and WebView2 components, © Microsoft Corporation, and
several open-source Rust libraries. Their terms are in [`packaging/licenses`](packaging/licenses) and in
the `licenses` folder of every package.
