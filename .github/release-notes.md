Polynya 1.2.2 is a security and maintenance release. It strengthens communication between the island and its modules, makes image previews and AI agent integrations safer, and fixes issues with Windows Search and notification package installation.

## What's new

* **Stronger isolation between Windows users.** Polynya restricts communication with its modules to the current Windows logon session. Built-in modules and the CLI check that the receiving process belongs to that session before sending messages, including notification contents and AI agent activity. The message format remains compatible with third-party integrations.
* **Safer image previews.** Polynya validates images supplied by modules before opening them. Clicking a preview opens a temporary copy in the default Windows viewer. Animated GIFs retain their animation, while SVG files are rendered locally and opened as PNG images. Polynya rejects network paths and filesystem redirections.
* **Safer AI agent hooks.** Polynya checks the installation path before registering hooks for Claude Code, Cursor, and Kimi Code. If the path contains unsupported special characters, Polynya removes its previous hooks and shows a warning. Spaces and Unicode letters remain supported. Codex uses a separate argument-based integration and is unaffected by this restriction.

## Fixes

* **Windows Search fallback.** When Everything is unavailable, selecting **Search Windows for** in the launcher now opens File Explorer with the search results, including on systems where the `search-ms` protocol has no registered handler.
* **Everything integration.** Polynya validates incoming search results and matches replies to their original queries to prevent malformed or outdated responses from disrupting file search. When Polynya is running with administrator privileges, the launcher falls back to Windows Search automatically.
* **Windows notification package installation.** The experimental notification module now uses a protected temporary directory during installation. Temporary package files are cleaned up after setup, including when installation fails.
* **Notification module restart.** Reinstalling the notification package no longer triggers a premature restart of the module while Windows is still registering it. Polynya waits for installation to finish before starting the module again.
* **WinGet packaging.** All three WinGet manifests now use schema `1.28.0`. We're skipping the WinGet submission for this release. To install or update to 1.2.2, use Scoop or the downloads below.

---

## Which file to download

| File | For whom |
| :--- | :--- |
| **`Polynya-1.2.2-x64-setup.exe`** | **Most people.** Installs for the current user, lets you pick modules, and can install Everything for file search. Updates in place and keeps your settings. |
| **`Polynya-1.2.2-arm64-setup.exe`** | The same installer built natively for Windows on ARM. |
| **`…-portable.zip` + `…-modules.zip`** | **Portable version.** Unpack both archives into the same folder and run `polynya.exe`. Settings and logs stay in that folder. |

> **Requirements & SmartScreen**
>
> Requires Windows 11. The builds are unsigned, so Windows may show *“Windows protected your PC”* on first run. Choose **More info → Run anyway** to proceed.

**Documentation** · [User guide](https://github.com/lyoraeth/polynya/blob/main/docs/guide.md) · [Limitations and FAQ](https://github.com/lyoraeth/polynya/blob/main/docs/troubleshooting.md) · [Module API](https://github.com/lyoraeth/polynya/blob/main/docs/module-api.md) · [Module examples](https://github.com/lyoraeth/polynya/blob/main/docs/module-examples.md) · [На русском](https://github.com/lyoraeth/polynya/blob/main/README.ru.md)
