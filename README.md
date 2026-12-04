<div align="center">

<img src="assets/icon/haze-1024.png" alt="Haze" width="128">

# Haze

**Press a shortcut to lock a window. Unlock it with your master password or Windows Hello.**

[![Release](https://img.shields.io/github/v/release/lx-kvn/Haze?include_prereleases&label=release)](https://github.com/lx-kvn/Haze/releases)
[![Downloads](https://img.shields.io/github/downloads/lx-kvn/Haze/total)](https://github.com/lx-kvn/Haze/releases)
[![Tests](https://img.shields.io/github/actions/workflow/status/lx-kvn/Haze/ci.yml?branch=main&label=tests)](https://github.com/lx-kvn/Haze/actions/workflows/ci.yml)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4)
![Built with Rust](https://img.shields.io/badge/built%20with-Rust-B7410E?logo=rust)
![UI: Slint](https://img.shields.io/badge/UI-Slint-2379F4)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

**English** · [繁體中文](README.zh-TW.md)

</div>

---

Stepping away from your desk with a chat, a mail client or a document still open? Press <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> and the window you picked is veiled in haze and locked, while every other window and app on your screen carries on as usual. When you want it back, enter your master password or use Windows Hello: the haze clears and the window is yours again.

<table align="center">
<tr><th>Light mode</th><th>Dark mode</th></tr>
<tr>
<td><img src="docs/screenshots/en/locked-light.png" alt="A locked window with the unlock card, light mode" width="400"></td>
<td><img src="docs/screenshots/en/locked-dark.png" alt="A locked window with the unlock card, dark mode" width="400"></td>
</tr>
</table>

## Features

- **Lock windows with a shortcut.** <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> locks the current window; <kbd>Win</kbd>+<kbd>Alt</kbd>+<kbd>U</kbd> unlocks them all at once. Both can be changed in Settings.
- **A stand-in takes the window's place.** The window you picked is hidden, and a stand-in that looks the same — but blurred, or a solid block of colour — sits exactly where it was. You can move it, resize it, minimise it, maximise it or snap it to a screen edge for split-screen; after unlocking, the real window keeps whatever position the stand-in had. Closing the stand-in, or quitting Haze, requires unlocking first.
- **Blurred or solid cover.** Blurred shows a blurred version of what was in the window you picked; solid is simply a plain block of colour. Both follow your system's light/dark mode.
- **Unlock with your master password or Windows Hello.** Your master password is 4–12 digits and unlocks as soon as you type the last one, no Enter needed. With Windows Hello, fingerprint, face, PIN and security keys all work. If you forget your master password, you can reset it with Windows Hello or your Windows account password.
- **Invisible in system previews.** Locked windows never show up in Alt+Tab, Win+Tab or taskbar thumbnails. If an app tries to bring its window back by itself, Haze hides it again.
- **Mute the window while it's locked** (optional), and restore its original volume state on unlock.
- **Crash-proof.** If Haze is force-closed, the next launch puts your windows back instead of leaving them hidden.
- **Protection against password guessing.** After 5 wrong tries, each new attempt waits longer (up to 15 minutes). Windows Hello still works during the wait.
- **English and Traditional Chinese** interface, following your Windows language by default.

<table align="center">
<tr><th>Solid cover</th><th>Settings</th></tr>
<tr>
<td><img src="docs/screenshots/en/solid.png" alt="Solid cover" width="400"></td>
<td><img src="docs/screenshots/en/settings.png" alt="Settings" width="400"></td>
</tr>
</table>

## What Haze can and can't do

Haze is an **anti-peeking tool**: it keeps passers-by from seeing your screen. But Haze is **not** security software, and it won't stop someone who is determined to get in. Anyone who can use your Windows account can end Haze from Task Manager, and the windows come back. If you need to protect your data, lock Windows itself (<kbd>Win</kbd>+<kbd>L</kbd>).

Also:

- Haze locks a **whole window**. In a browser or tabbed Notepad, every tab in that window is locked together.
- Windows **running as administrator** can't be locked (Haze runs with normal rights).
- Tested on **Windows 11** only. Windows 10 should work but hasn't been tested yet.

## How to install

Download from [**Releases**](https://github.com/lx-kvn/Haze/releases):

| File | What it is |
|---|---|
| `Haze-x.y.z-setup-x64.exe` | Installer. No administrator rights needed; installs for your account only, with a Start menu entry and an uninstaller. |
| `Haze-x.y.z-portable-x64.zip` | Portable. Unzip it anywhere and run `Haze.exe`. |
| `SHA256SUMS.txt` | Checksums, to confirm the download wasn't altered. |

> [!NOTE]
> **Haze isn't code-signed yet**, so Windows will show *"Windows protected your PC"*. Click **More info → Run anyway**.
> If you'd rather build it yourself, see [here](#if-you-want-to-build-it-yourself).

Starting with 0.1.2, every release file is built by GitHub Actions straight from this repository. With the [GitHub CLI](https://cli.github.com/) you can check that yourself:

```powershell
gh attestation verify Haze-x.y.z-setup-x64.exe --repo lx-kvn/Haze
```

On first launch Haze asks you to set a master password and tells you it will start with Windows (you can turn that off right there, or later in Settings). After that it lives in the system tray. If you're upgrading from 0.1.x, Haze asks you to change your master password to 4–12 digits before you can lock anything.

### Uninstall

Quit Haze first from the tray menu (**Quit Haze** — it asks you to verify, then unlocks everything before quitting). The uninstaller won't close Haze for you on purpose: if Haze were force-closed, locked windows would stay hidden until Haze runs again. Then uninstall from **Settings → Apps**. You'll be asked whether to also delete your settings and master password in `%APPDATA%\Haze`.

## If you want to build it yourself

Needs Rust 1.93+ and the MSVC build tools (Visual Studio Build Tools with the "Desktop development with C++" workload).

```powershell
git clone https://github.com/lx-kvn/Haze.git
cd Haze
cargo build --release
# → target\release\Haze.exe
```

To build the installer and zip too, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) and run `pwsh -File tools/build-release.ps1`. See [docs/release.md](docs/release.md).

## How it's built

Rust + the [`windows`](https://github.com/microsoft/windows-rs) crate for everything Win32, and [Slint](https://slint.dev) (software renderer) for the UI. The title bars, unlock card and tray menu are all drawn by Haze itself, in a style inspired by Apple's design — learning that design language is one of the goals of this project.

Design decisions are written down as ADRs in [`docs/adr/`](docs/adr/) (in Traditional Chinese), and the technical experiments behind them are in [`experiments/`](experiments/).

> **This project was built with the help of Claude (Anthropic's AI).** The code and experiments were written together with an AI. Bug reports and code review are very welcome.

## License

[MIT](LICENSE)
