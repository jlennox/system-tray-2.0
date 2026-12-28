# System Tray 2.0

An improved system tray flyout for Windows 11.

- Pinned, normal, and hidden (visible under a fold) icons.
- Sortable and searchable list.
- Has things important to humans, like words, not just a dozen small difficult to differentiate blue icons.

<img src="screenshots/small.png" alt="Normal view" width="627">

<img src="screenshots/large.png" alt="Showing the hidden icons" width="608">

## How it works

Files:
- `%APPDATA%\system-tray-2\settings.json`
- `%LOCALAPPDATA%\system-tray-2\log.txt`
- `%LOCALAPPDATA%\system-tray-2\log.previous.txt`

Features:
- Shift+click on Explorer's chevron to open normal hidden icon fold.

`Shell_NotifyIcon` sends each call to Explorer's `Shell_TrayWnd` as a
`WM_COPYDATA` message. `tray_hook.dll` is loaded into Explorer's taskbar thread
with a `WH_CALLWNDPROCRET` hook. After Explorer handles a call, the hook copies
the call and Explorer's response back to us.

The DLL is loaded from a copy in `%LOCALAPPDATA%\system-tray-2` named by its hash.

At startup the app broadcasts `TaskbarCreated` so running programs re-register
their icons.

The Explorer system tray flyout chevron is handled with a low-level mouse hook.
UI Automation tracks where the chevron is.

Limitations:

- A program that ignores `TaskbarCreated` doesn't show up until it next updates
  its icon or restarts. Starting with Windows avoids most of this.
- The hook DLL runs inside Explorer. It is kept small, and it reports failures
  to the debugger (prefixed `[tray-hook]`, visible in DebugView) instead of
  panicking.

## Building

```
cargo build --release
```