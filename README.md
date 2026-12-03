<div align="center">

<img src="assets/icon/haze-1024.png" alt="Haze" width="128">

# Haze

**Lock any window with one shortcut. Unlock it with your password or Windows Hello.**

[![Release](https://img.shields.io/github/v/release/lx-kvn/Haze?include_prereleases&label=release)](https://github.com/lx-kvn/Haze/releases)
[![Downloads](https://img.shields.io/github/downloads/lx-kvn/Haze/total)](https://github.com/lx-kvn/Haze/releases)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4)
![Built with Rust](https://img.shields.io/badge/built%20with-Rust-B7410E?logo=rust)
![UI: Slint](https://img.shields.io/badge/UI-Slint-2379F4)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

**English** · [繁體中文](README.zh-TW.md)

</div>

---

Stepping away from your desk with a chat, a mail client or a document open? Press <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> and that window is replaced, in place, by a blurred cover window. Everything else on your screen keeps working. Come back, enter your master password or use Windows Hello, and the window returns exactly where it was.

<div align="center">
<img src="docs/screenshots/en/locked-light.png" alt="A locked window with the unlock card" width="49%">
<img src="docs/screenshots/en/locked-dark.png" alt="The same, in dark mode" width="49%">
</div>

## Features

- **One shortcut, one window.** <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> locks the window in focus; <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>U</kbd> unlocks every locked window at once. Both are configurable.
- **A stand-in, not a black box.** The locked window is hidden and a stand-in of the same size takes its place. You can still move, resize, minimise, maximise and snap it; closing needs an unlock first.
- **Blurred or solid cover.** Blurred shows the window as it was when locked, too blurry to read; solid is a plain colour. Both follow your light/dark mode.
- **Password or Windows Hello.** Fingerprint, face, PIN or security key all work. Forgot the master password? Reset it with Windows Hello or your Windows account password.
- **No peeking through system previews.** Locked content never shows in Alt+Tab, Win+Tab or taskbar thumbnails. If the app tries to bring its own window back, Haze hides it again.
- **Mutes the app while it's locked** (optional), and restores the volume state on unlock.
- **Survives crashes.** If Haze is force-closed, the next launch puts your windows back instead of leaving them hidden.
- **Wrong-password throttling.** After 5 wrong tries, each new attempt waits longer (up to 15 minutes). Windows Hello still works during the wait.
- **English and Traditional Chinese** interface, following your Windows language by default.

<div align="center">
<img src="docs/screenshots/en/solid.png" alt="Solid cover" width="49%">
<img src="docs/screenshots/en/settings.png" alt="Settings" width="49%">
</div>

## What Haze is — and isn't

Haze is a **privacy curtain**. It stops casual snooping: someone switching windows, glancing at thumbnails, or dragging the stand-in away.

It is **not** a security boundary. Anyone who can use your Windows account can end Haze from Task Manager, and the windows come back. For real protection, lock Windows itself (<kbd>Win</kbd>+<kbd>L</kbd>).

Also worth knowing:

- Haze locks a **whole window**. In a browser or tabbed Notepad, every tab in that window is locked together.
- Windows running **as administrator** can't be locked (Haze runs with normal rights).
- Tested on **Windows 11**. Windows 10 should work but hasn't been tested yet.

## Install

Download from [**Releases**](https://github.com/lx-kvn/Haze/releases):

| File | What it is |
|---|---|
| `Haze-x.y.z-setup-x64.exe` | Installer. No administrator rights needed; installs for your account only. Adds a Start menu entry and an uninstaller. |
| `Haze-x.y.z-portable-x64.zip` | No installer. Unzip anywhere and run `Haze.exe`. |
| `SHA256SUMS.txt` | Checksums, to confirm the download wasn't altered. |

> [!WARNING]
> **Haze isn't code-signed yet**, so Windows SmartScreen will say *"Windows protected your PC"*. Click **More info → Run anyway**. Signing certificates cost money every year; if that changes, this note goes away.
> If you'd rather not trust a binary, [build it yourself](#build-from-source) — it's the same code.

On first launch Haze asks you to set a master password and tells you it will start with Windows (you can turn that off right there or later in Settings). After that it lives in the system tray.

### Uninstall

Quit Haze first from the tray menu (**Quit Haze** — it asks you to verify, then unlocks everything). The uninstaller won't close Haze for you on purpose: force-closing it would leave locked windows hidden until Haze runs again. Then uninstall from **Settings → Apps**. You'll be asked whether to also delete your settings and master password in `%APPDATA%\Haze`.

## Build from source

Needs Rust 1.93+ and the MSVC build tools (Visual Studio Build Tools with the "Desktop development with C++" workload).

```powershell
git clone https://github.com/lx-kvn/Haze.git
cd Haze
cargo build --release
# → target\release\Haze.exe
```

To build the installer and zip too, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) and run `pwsh -File tools/build-release.ps1`. See [docs/release.md](docs/release.md).

## How it's built

Rust + the [`windows`](https://github.com/microsoft/windows-rs) crate for everything Win32, and [Slint](https://slint.dev) (software renderer) for the UI. The custom title bars, unlock card and tray menu are drawn by Haze itself, in a style inspired by Apple's design — learning that design language is one of the goals of this project.

Design decisions are written down as ADRs in [`docs/adr/`](docs/adr/) (in Traditional Chinese), and the technical experiments behind them are in [`experiments/`](experiments/).

> **Built with substantial help from Claude (Anthropic's AI).** The code, the experiments and this README were written in collaboration with an AI. Bug reports and code review are very welcome.

## License

[MIT](LICENSE)
