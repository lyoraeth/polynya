Polynya 1.2.1 makes the notification stack fit more comfortably on crowded taskbars and fixes issues with module switching, media artwork, and fullscreen transitions.

## What's new

* **Grouped notifications.** The newest notification in a series takes one spot on the taskbar. For Windows notifications, a series is identified by the app and notification title. The compact stack shows one icon per series and keeps up to three hidden notifications, which you can open individually.
* **A compact layout for crowded taskbars.** If a full notification chip cannot fit, Polynya shows the start of its title with a fading edge. In tighter spaces, only the compact stack remains. Its newest icon still changes when another notification arrives.

## Fixes

* **Module switching.** Turn a regular module off and back on in **Settings → Modules** to restart it without restarting Polynya. The previous process finishes before its replacement starts, and `polynya modules reload` refreshes hooks for enabled modules.
* **Codex completion notifications.** The AI agents module now registers its completion hook in the directory set by `CODEX_HOME`. This restores the **Done** chip for Codex CLI sessions that use a custom profile directory.
* **Fullscreen taskbar colors.** Polynya keeps the last captured taskbar colors while a fullscreen app covers the panel and samples the taskbar again after you leave fullscreen.
* **Player artwork.** Wide artwork, including YouTube thumbnails, is center-cropped to a square with its proportions preserved.
* **Terminal command notifications.** Polynya tracks which window actually received focus during a switch. This fixes missed transitions when you leave a terminal that was already active at startup or switch windows quickly.
* **CI maintenance.** The CI workflow now requests read-only access to repository contents, addressing CodeQL warnings about implicit token permissions. Rust imports were also formatted to pass the CI formatting check.

---

## Which file to download

| File | For whom |
| :--- | :--- |
| **`Polynya-1.2.1-x64-setup.exe`** | **Most people.** Installs for the current user, lets you pick modules, and can install Everything for file search. Updates in place and keeps your settings. |
| **`Polynya-1.2.1-arm64-setup.exe`** | The same installer built natively for Windows on ARM. |
| **`…-portable.zip` + `…-modules.zip`** | **Portable version.** Unpack both archives into the same folder and run `polynya.exe`. Settings and logs stay in that folder. |

> **Requirements & SmartScreen**
>
> Requires Windows 11. The builds are unsigned, so Windows may show *“Windows protected your PC”* on first run. Choose **More info → Run anyway** to proceed.

**Documentation** · [User guide](https://github.com/lyoraeth/polynya/blob/main/docs/guide.md) · [Limitations and FAQ](https://github.com/lyoraeth/polynya/blob/main/docs/troubleshooting.md) · [Module API](https://github.com/lyoraeth/polynya/blob/main/docs/module-api.md) · [Module examples](https://github.com/lyoraeth/polynya/blob/main/docs/module-examples.md) · [На русском](https://github.com/lyoraeth/polynya/blob/main/README.ru.md)
