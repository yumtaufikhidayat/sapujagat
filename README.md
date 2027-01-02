<img src="assets/icon.png" alt="Sapu Jagat icon" width="96">

# Sapu Jagat

[![CI](https://github.com/yumtaufikhidayat/sapujagat/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/yumtaufikhidayat/sapujagat/actions/workflows/ci.yml)

A terminal-based disk cleaner for macOS and Linux (Debian, Red Hat, and their derivatives) that explains what each item is before moving anything to Trash. Built for developer caches and build artifacts including Gradle, Android Studio, Android emulators, Xcode, Kotlin/Native, Homebrew, CocoaPods, npm, Yarn, and pip.

> **macOS: Apple Silicon only. Intel Macs are not supported.**

![Sapu Jagat v0.1.2 in dry-run mode with demo data: SAFE, KEEP and REVIEW counts in the header, categories on the left, findings sorted by size with DerivedData opened down to one highlighted file, the preview pane beside it, the details panel below, and the Claude chat panel on the right](screenshot.png)

*Dry-run mode in a wide terminal, with the app version next to its name: `categories`, `findings` with `DerivedData` opened, `preview`, `details` below, and the Claude chat open on the right with nothing sent yet.*

## Installation

1. Install OS prerequisites (`procps` / `procps-ng` provides `pgrep` for busy-app detection):
   - **macOS (Apple Silicon only):** `xcode-select --install`
   - **Debian, Ubuntu, Linux Mint:** `sudo apt update && sudo apt install -y build-essential curl git procps`
   - **Fedora, RHEL, Rocky, AlmaLinux:** `sudo dnf install -y gcc curl git procps-ng`
2. Install Rust, then restart your terminal:
   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```
3. Install Sapu Jagat from Git:
   ```sh
   cargo install --locked --git https://github.com/yumtaufikhidayat/sapujagat
   ```

If `sapujagat` is not found, add Cargo's bin directory to your `PATH` (`export PATH="$HOME/.cargo/bin:$PATH"` in `~/.zshrc` or `~/.bashrc`).

## Step by step: from install to an empty Trash

1. **Install** Sapu Jagat as described above.
2. **Look around without changing anything** (optional): `sapujagat --scan` prints what was found.
3. **Open the app** with `sapujagat`. It starts in **`DRY-RUN`** mode (green label in the header), so nothing can be moved yet. A `dry_run = false` line in your config changes this.
4. **Browse.** Move with `↑`/`↓`. Press `Enter` on a finding or folder to open it. The pane on the right previews the highlighted file.
5. **Select.** Press `Space` on a finding, folder, or file, or `Ctrl+A` for every `SAFE` item in the current category. Read the level and note first: `REVIEW` items have consequences.
6. **Simulate.** Press `Ctrl+C` to open `confirm`, read the list of paths, then press `y`. The `Simulation (dry-run)` dialog shows what would move. Press any other key to close it.
7. **Turn dry-run off.** Press `Ctrl+D`; the header now says **`LIVE RUN`**. Close the apps that use those folders (IDE, emulator, Simulator, Gradle daemon).
8. **Move to Trash.** Press `Ctrl+C`, check every line in `confirm` (lines marked `skipped` will not move), then press `y`. Read the result: `Moved to Trash`, `Partly moved to Trash`, or `Nothing was moved`, with reasons for anything left behind.
9. **Check your projects and tools.** Everything is still in Trash. To restore something, drag it back to its original folder (on macOS, Finder may not offer "Put Back").
10. **Empty Trash** yourself to free the space: on macOS open Trash from the Dock and choose **Empty Trash** (`Shift+Cmd+Delete` in Finder); on Linux use your file manager's **Empty Trash**. This removes **everything** in Trash, not only what Sapu Jagat moved, and cannot be undone.

To go back to simulating, press `Ctrl+D` again.

## Commands

```sh
sapujagat            # Open the interactive terminal UI
sapujagat --scan     # Print scan results without modifying anything
sapujagat --init     # Create ~/.config/sapujagat/config.toml (does not overwrite)
sapujagat --version  # Print version (-V)
sapujagat --help     # Print CLI help (-h)
```

## Screen layout

- **Header:** totals, mode (`DRY-RUN` or `LIVE RUN`), Claude status, disk usage of the volume that holds `HOME`, and the number of `SAFE`, `KEEP`, and `REVIEW` findings across all categories. A third line appears when a newer release exists. Sizes are 1024-based, so they can differ from Finder.
- **`categories`** (left) filters the findings. **`findings`** lists them by size and opens as a tree down to single files. **`details`** explains the highlighted row. A `+` after a size means some entries could not be read.
- **`preview`** is open from the start and follows the highlighted row. For files it shows text (first 64 KB) or, for binaries, only information; for folders and findings it shows the description. Secrets are hidden and symlinks are not followed. **Every file you highlight is read and shown on screen**, so take care when sharing your screen.

| Terminal width | Layout |
| --- | --- |
| 140 columns or more | `findings`, `preview`, and chat side by side |
| 100 to 139 | `preview` on the right; chat opens below it |
| Under 100 | `preview` below the list, replacing `details`; chat covers the screen |

Long names in `findings` scroll sideways with `Shift+←/→` (or a horizontal trackpad swipe, if your terminal sends it); checkboxes, levels, and sizes stay in place. Mouse clicks and the scroll wheel work too.

## Keys

The footer always shows the keys for the panel that has focus. `Ctrl` is the default modifier.

| Key | Action |
| --- | --- |
| `↑`/`↓` or `k`/`j` | Move in the list; scroll the preview or a dialog |
| `←`/`→` | Focus `categories` or `findings` |
| `Shift+←/→` | Scroll long names |
| `Enter` | Open or close a folder; on a file, reopen the preview if closed |
| `Space` | Select or unselect the highlighted row |
| `Tab` | Cycle `findings`, `preview`, and chat. With the preview and chat closed, next category |
| `Shift+Tab` | Previous category |
| `Esc` | From `findings`, close chat first, then the preview; from a panel, close that panel |
| `Ctrl+A` | Select or unselect all `SAFE` items in the category |
| `Ctrl+C` | Open `confirm` |
| `Ctrl+D` | Turn dry-run off or on |
| `Ctrl+R` | Rescan (clears the selection) |
| `Shift+?` | Open or go to chat |
| `Ctrl+Q` | Quit |

Selection and action keys do nothing while the preview or chat has focus (press `Tab` to go back); `Space` needs `findings`.

## Choosing what to remove

`[x]` means the whole row is selected, `[-]` only part of it, and ` - ` that it cannot be selected (`KEEP`/`MANUAL` findings, symlinks, and `.jks`/`.keystore` files).

- Checking a folder moves the whole folder. Unchecking something inside splits it: only the remaining listed paths move.
- **`confirm` is the exact list.** Execution moves only those paths. A path that changed after `confirm` opened is skipped (`changed since confirmation`).
- **Unchecked wins where rules overlap:** a checked folder that contains another, unchecked finding moves only the rest. A path belongs to the finding with the deepest folder that contains it.
- If a top-level entry contains a `.jks` or `.keystore` anywhere, everything checked inside it is skipped. Custom rules do the same for `.git`.
- Only a plain lowercase `y` confirms.

## Customization

Run `sapujagat --init` to create `~/.config/sapujagat/config.toml` (see [config.example.toml](config.example.toml)). Omitted sections or fields fall back to defaults, and unknown fields or typos are rejected on startup.

- `dry_run` — `true` (default) or `false`.
- `[theme]` — `preset` (`"catppuccin-mocha"`, `"gruvbox"`, or `"terminal"`) and optional `accent` color (for example `"#a6e3a1"`).
- `[keys]` — `modifier` (`"Ctrl"` or `"Cmd"`) and single-character bindings (`quit`, `up`, `down`, `toggle`, `select_safe`, `clean`, `dry_run`, `rescan`, `ask`).
- `[ai]` — `enabled` (`true` by default), `command` (`"claude"` by default), `model` (`"sonnet"` by default; e.g. `"haiku"`, or `""` for Claude's default), and `share_listing` (`true` by default; automatically includes the highlighted folder's largest entries with each question; set to `false` to disable).
- `[update]`: `check` (`true` by default; see [Update notice](#update-notice)).
- `[rules]` — `disable` (built-in rule IDs to hide, e.g. `["yarn", "pip"]`) and `[[rules.custom]]` (`name`, `path`, optional `note`).

## Update notice

When the terminal UI opens, Sapu Jagat runs your system `curl` once in the background to send a `HEAD` request to `https://github.com/yumtaufikhidayat/sapujagat/releases/latest` (User-Agent `sapujagat`, 5 second limit). No findings, paths, or settings are sent; GitHub sees the request and your IP address, as with any web visit. If a newer version exists, the header shows it with the release link. Nothing is downloaded or installed. Offline, without `curl`, or on any error, nothing is shown.

To turn it off, add this to `~/.config/sapujagat/config.toml`:

```toml
[update]
check = false
```

`--scan`, `--init`, `--version`, and `--help` never make this request.

## Safety

Every built-in finding has a hardcoded level (`SAFE`, `REVIEW`, `KEEP`, `MANUAL`), never decided by AI. Sapu Jagat starts in dry-run, moves only to the OS Trash, and never deletes permanently or empties Trash.

Important limits:

- **Keystore detection is extension-only:** only `.jks` and `.keystore`. Formats such as `.p12`, `.pfx`, `.pem`, or `.key` are **not** protected from being moved.
- **Custom folders can be broad:** custom rules refuse protected folders and entries containing `.git` or keystores, but anything else you configure is movable.
- **Busy-app detection is incomplete:** it runs only for some built-in rules, after you press `y`.
- **A short gap remains between the last check and the move.** Close apps that write to the folders you are cleaning.

See [docs/SAFETY.md](docs/SAFETY.md) for the full details.

## Chat with AI (optional)

`Shift+?` asks your locally installed [Claude Code](https://code.claude.com/docs/en/setup) about the highlighted finding, using your own account and quota. It runs isolated, with all tools disabled.

- **Sent:** your question, the finding's name, paths, size, level and note, recent questions and answers, and (by default) the names, sizes, and dates of its 20 largest entries. File contents and preview text are never sent.
- **Names are visible to Claude.** Common credential names are replaced, but the filter is not exhaustive. `KEEP`/`MANUAL` findings and symlinked folders are never listed. Set `share_listing = false` to send no listing.
- **Not logged in or not installed:** `Enter` sends nothing and keeps your text. Run `claude` in another terminal and log in, press `Enter` to re-check, then `Enter` again to send.
- **Turn it off** with `enabled = false` under `[ai]`.

Input editing, isolation flags, and the exact data rules are in [docs/SAFETY.md](docs/SAFETY.md#chat-with-ai-invocation-and-data-sent).

## Platform status

- **macOS (Apple Silicon):** tested with automated tests, dummy-data runs, and a real move to Trash. The real move to Trash was done with an earlier build and was not repeated for v0.1.2. Intel Macs are not supported.
- **Linux (Debian, Red Hat, and derivatives):** supported, including display-only `MANUAL` entries for APT and DNF caches (do not run with `sudo`). The interactive UI has **not** been tried on Linux yet.
- **CI:** [.github/workflows/ci.yml](.github/workflows/ci.yml) passed on macOS, Ubuntu, Debian, and Fedora at commit `07aaab5` (v0.1.2).
- **Release binaries (v0.1.2):** Apple Silicon and Linux (glibc 2.34 or newer).
  - macOS: `--version` and `--help` were run on macOS 27.3.
  - Linux: `--version` and `--help` were run in Debian 12 and Rocky Linux 9.9 containers, on x86_64 (emulated) and ARM64.
  - The test suite passed (168 tests) in the ARM64 Linux build container. The x86_64 Linux release binary was **not** tested with it (emulated build).
- **Update notice:** covered by automated tests; not yet seen against a real release newer than the running one.

## Updating and uninstalling

Close Sapu Jagat before updating or uninstalling:

```sh
# Update (run `rustup update stable` first if your Rust toolchain is outdated)
cargo install --locked --force --git https://github.com/yumtaufikhidayat/sapujagat

# Uninstall (removing config is optional)
cargo uninstall sapujagat
rm -rf ~/.config/sapujagat
```

Updating preserves `~/.config/sapujagat/config.toml`. Files already moved to Trash remain there until you empty Trash.

## Contributing

Contributions are welcome — please send a Pull Request. All of the following checks must pass:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Deletion behaviour may only be tried on dummy data, never on real personal or project directories.

## License

Sapu Jagat is licensed under the [MIT License](LICENSE). You may use, copy, modify, merge, publish, distribute, sublicense, and sell copies of the software, provided that the copyright notice and permission notice are included in all copies or substantial portions of the software. The software is provided without warranty of any kind. Copyright (c) 2026 Taufik Hidayat.
