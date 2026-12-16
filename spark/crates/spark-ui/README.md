# spark233

This Windows preview implements the first parts of the [Pane migration plan](../../docs/pane-rust-gpui-kit-plan.md). The crate follows the [GPUI Kit getting-started scaffold](https://github.com/longbridge/gpui-kit/blob/v0.12.0/website/docs/getting-started.md). It uses Kit's application bootstrap, root view, search input, and virtualized list. The launcher indexes the current user's and all users' Start menu shortcuts.

External plugin installation, execution, and RPC sessions currently compile only for tests. Production builds retain manifest, permission, and settings sync support without an entry point for running external plugins. Mouse gestures were removed from the current product scope. Historical migration plans describe earlier goals. The [current checklist](../../docs/rust-workspace-clippy-todo.md) records implementation and acceptance status.

## Build

Use Rustup and an x64 Visual Studio Developer PowerShell with the C++ desktop workload and Windows SDK installed. Run this from the repository root.

```powershell
cargo build --workspace --release --locked
cargo test --workspace --locked
cargo lint
.\target\release\spark233.exe
```

The project pins Rust 1.100.1, GPUI Kit 0.12.0, and the upstream GPUI snapshot 0.3.15 through the lockfile.

## Package

Prepare a single staging directory with the x64 release components below. Install the .NET 10 SDK to build the standalone setup EXE. Run the packaging scripts from the repository root in the same Developer PowerShell used to build the app.

| Staged path | Source |
| --- | --- |
| `Pane.Native.dll` | Run [build-native.ps1](../../scripts/build-native.ps1) from the repository root |
| `NativeCapture/`, `NativeOcr/` | Complete components from the locked [native capture and OCR build](../Pane.Capture/README.md) |
| `DictionaryData/` | `Pane-ECDICT-v1.zip` and its checksum from [the dictionary packaging script](../../scripts/package-dictionary.ps1) |

The locked ECDICT database can be reproduced on Windows with Python 3.12.7 and its bundled SQLite 3.45.3. Run the [pinned dictionary generator](https://github.com/bhwa233/galaxy-tools/tree/6156e9396873bb8b50440309ec572a362fc8a0d5/scripts/dictionary) with `--source-dir` and `--output <source-directory>/ecdict.sqlite`, then save its generated `provenance.json` with LF line endings. Pass that directory to `package-dictionary.ps1 -SourceDirectory` to verify all three files and create the ZIP.

```powershell
./scripts/package-rust-portable.ps1 -NativePayloadRoot ./out/native-payload
./scripts/package-rust-setup.ps1 -NativePayloadRoot ./out/native-payload
```

Use the dictionary panel's **Import dictionary** action to select the bundled ZIP.

## Install and uninstall

Run the versioned installer in `dist/spark233-setup`. The EXE contains the full application payload and starts spark233 after installation. The default install directory is `%LOCALAPPDATA%\Programs\spark233`. Use `-InstallDir` to choose another directory or `-Autostart` to start spark233 when you sign in. You can also run `install-spark233.ps1` from the same bundle and launch from the Start menu.

To remove spark233, quit it from the tray and uninstall it from Windows Installed apps. You can also run `uninstall-spark233.ps1` in the install directory. Uninstall keeps your data in `%LOCALAPPDATA%\PaneRust`. If spark233 changed the system Win+V settings, uninstall restores them. Sign out and back in to reload the shortcut.

## Release and update

Run the setup packager with `-Release` to set the version from the Hong Kong date and existing local tags, rebuild the application, and produce `spark233-setup-<version>.exe`. Tag the release `spark233-v<version>` and attach that installer plus `SHA256SUMS.txt`. The local setup directory's checksum file covers every file in that bundle. To stage the release assets after packaging, run the following from the repository root.

```powershell
$release = New-Item -ItemType Directory -Path 'dist/spark233-release' -Force
$version = (Get-Content -LiteralPath 'src/Pane.Rust/release-version.txt' -Raw).Trim()
$name = "spark233-setup-$version.exe"
$installer = Copy-Item -LiteralPath (Join-Path 'dist/spark233-setup' $name) -Destination $release.FullName -PassThru
$hash = (Get-FileHash -LiteralPath $installer.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $name" | Set-Content -LiteralPath (Join-Path $release.FullName 'SHA256SUMS.txt') -Encoding Ascii
```

The client looks for stable spark233 tags in Releases on bhwa233/spark233. An HTTPS mirror can return a single GitHub-style release object with a stable `spark233-v<version>` tag and HTTPS asset URLs. The client opens the official GitHub release page and fetches `SHA256SUMS.txt` directly from that tag on GitHub, including for mirrored downloads. Installation requires access to this official checksum file.

The client verifies the setup EXE against its SHA-256 before quitting. Setup waits for the old process, installs the full payload into the registered installation or the active portable directory, and restarts spark233. An existing manual install keeps its registered directory and sign-in preference.

## Run

- `Alt+Space` toggles the launcher.
- `Alt+V` opens clipboard history. Click the history panel to focus it, then press Enter to paste the selected item or Shift+Enter to paste text or file paths as plain text.
- `Ctrl+Alt+N` opens the notes manager. Notes autosave, and the clock button opens the selected note's version history.
- Open Words from the tray or from a clipboard history item. To open it from selected text or the clipboard with a global shortcut, set a Words hotkey in Settings. Leave the field blank to clear the binding.
- Search for `gj`, `shutdown`, or a request such as `shutdown 30 min` in the launcher to open the power timer. The notification area icon provides another entry point to the panels.
- Type a shortcut name to filter results. Select with the arrow keys or mouse and press Enter or click to open it.
- Escape hides the launcher and returns focus to the previous window. `Ctrl+Q` exits from the launcher.
- Pass `--autostart` to start with the launcher hidden.

The preview stores clipboard history and notes in `%LOCALAPPDATA%\PaneRust`. Set `PANE_RUST_DATA_DIR` before launch to use another directory. A Windows message thread owns each global shortcut and releases it on exit. The launcher builds its index at startup.

## Window host probe

Run `.\target\release\spark233.exe --autostart --window-probe` to show a topmost desktop test card and start the launcher and clipboard panel hidden. In this mode, `Ctrl+Alt+Shift+R` toggles the launcher so the regular preview can keep using `Alt+Space`. `Alt+V` opens or hides clipboard history.

The clipboard panel opens without taking focus. Clicking the text gives it focus and Escape returns focus to the prior window. The close button destroys the panel and releases its hotkey. The test card stays passive and can be closed with its close button.

## Verification

The Windows x64 Release build was exercised with a real Start menu shortcut. The shared host check covered active launcher activation and focus return, passive clipboard reveal and click-to-focus, and topmost card display and clicks without activation. It checked clipboard hotkey reuse after destroying its window, Enter opening the matching shortcut, and launcher hotkey reuse after clean exit.

Mixed-DPI movement, live switching between light and dark themes, and a full performance comparison remain to be verified. This preview searches Start menu shortcuts by name. The broader Pane search providers are planned for the next launcher milestone.

## Source

- `src/main.rs` reads the preview arguments.
- `src/app.rs` starts the GPUI app, opens the windows and runs the background tasks.
- `src/app/window_host.rs` owns window policies, hotkeys and tasks.
- `src/ui.rs` renders the GPUI Kit views and routes UI actions to the app.
- `src/launcher.rs` reads and searches shortcuts.
- `src/platform.rs` supplies Windows known folders, hotkeys, focus, and Shell opening.
