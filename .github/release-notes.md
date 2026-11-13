Polynya 1.2.0 adds background release checks, a configurable launcher hotkey, and distribution through Scoop and WinGet.

## What's new

* **Background and manual release checks.** Polynya checks GitHub Releases after startup and then once a day. A newer stable version is announced once in the notification stack. In **Settings → About**, the update button shows the available version and opens its release page; the same button starts a manual check. Updates are installed with the installer or package manager, or by replacing the portable files.
* **Configurable launcher hotkey.** In **Settings → Launcher hotkey**, click the current binding and press the combination you want to use. **Esc** cancels recording; **Delete** disables the hotkey. `Alt+Space` remains the default, and the magnifier still opens the launcher. The binding is saved as `hotkey.launcher` in `config.ini`. The recorder, update states and error messages are available in English, Russian, Chinese and Japanese.
* **Scoop and WinGet packages.** Polynya can be installed and updated through either package manager, with Everything declared as a required dependency. Package manifests are generated from the tagged sources and final release files when a stable release is published. WinGet availability follows Microsoft's catalog validation. Installation and update commands are listed in the **[README](https://github.com/lyoraeth/polynya#installation)**.

## Fixes

* **Silent installation and uninstall.** Silent setup no longer launches Polynya or invokes its bundled Everything and notification-package installers. Silent uninstall keeps settings and logs without asking a question; interactive uninstall still offers the choice to delete them.
* **Scoop updates and rollback.** The core and bundled modules switch versions together. Settings, logs, custom modules and autostart are preserved, and ordinary updates keep the existing notification identity package. Close Polynya with `polynya quit` before updating and launch it again afterwards.
* **Package operation errors.** Scoop lifecycle hooks stop on file or registry errors and keep the autostart retry marker if restoration fails. Conflicting module paths are reported explicitly, preserving the user's files.

---

## Which file to download

| File | For whom |
| :--- | :--- |
| **`Polynya-1.2.0-x64-setup.exe`** | **Most people.** Installs for the current user, lets you pick modules and optionally installs Everything for file search. Updates in place and keeps your settings. |
| **`Polynya-1.2.0-arm64-setup.exe`** | The same installer built natively for Windows on ARM (Snapdragon and others). |
| **`…-portable.zip` + `…-modules.zip`** | **Portable version:** unpack both archives into the same folder and run `polynya.exe`. Settings and logs stay in that folder. |

> **Requirements & SmartScreen:** Windows 11 only (Windows 10 is not supported). Builds are not code-signed yet, so if Windows shows *"Windows protected your PC"* on first run, click **More info → Run anyway**.

**Documentation:** [User guide](https://github.com/lyoraeth/polynya/blob/main/docs/guide.md) · [Limitations and FAQ](https://github.com/lyoraeth/polynya/blob/main/docs/troubleshooting.md) · [Module API](https://github.com/lyoraeth/polynya/blob/main/docs/module-api.md) · [Module examples](https://github.com/lyoraeth/polynya/blob/main/docs/module-examples.md) · [На русском](https://github.com/lyoraeth/polynya/blob/main/README.ru.md)
