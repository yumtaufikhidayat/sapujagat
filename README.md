<img src="assets/icon.png" alt="Sapu Jagat icon" width="96">

# Sapu Jagat

[![CI](https://github.com/yumtaufikhidayat/sapujagat/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/yumtaufikhidayat/sapujagat/actions/workflows/ci.yml)

A terminal-based disk cleaner for macOS and Linux (Debian, Red Hat, and their derivatives) that explains what each item is before moving anything to Trash. Built for developer caches and build artifacts including Gradle, Android Studio, Android emulators, Xcode, Kotlin/Native, Homebrew, CocoaPods, npm, Yarn, and pip.

> **UI language note:** The terminal UI, CLI help, and on-screen labels are in **Indonesian**. On-screen labels are quoted verbatim throughout this documentation (for example: `AMAN`, `CEK DULU`, `JANGAN`, `MANUAL`, `kategori`, `temuan`, `penjelasan`, `konfirmasi`, `DRY-RUN`, `HAPUS SUNGGUHAN`).

![Sapu Jagat screenshot](screenshot.png)

## Installation

1. Install OS prerequisites (`procps` / `procps-ng` provides `pgrep` for busy-app detection):
   - **macOS:** `xcode-select --install`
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

## Usage

```sh
sapujagat            # Open the interactive terminal UI
sapujagat --scan     # Print scan results without modifying anything
sapujagat --init     # Create ~/.config/sapujagat/config.toml (does not overwrite)
sapujagat --version  # Print version (-V)
sapujagat --help     # Print CLI help (-h)
```

### Panels and navigation

The main screen has three panels: **`kategori`** (left, category filter), **`temuan`** (top right, findings sorted by disk usage; `+` next to a size indicates unreadable entries, so actual usage may be larger), and **`penjelasan`** (bottom right, explanation note and matched paths).

Focus starts in `temuan` (highlighted with a thick accent border). Press `←` to focus `kategori` or `→` to focus `temuan` without changing the active category or cursor. `↑`/`↓` (or `k`/`j`) move within the active panel without wrapping; `Tab`/`Shift+Tab` cycle categories (wrapping) without changing focus; `Space` (`Spasi`) toggles selection only while `temuan` is focused.

Pressing `Shift+?` opens `chat Claude` as a right side panel (about 38% wide) when the terminal is at least 100 columns wide, keeping `kategori`, `temuan`, and `penjelasan` visible. While the side panel is open in wide layout, `Tab` switches focus between `chat Claude` and `temuan` (preserving draft input), `Shift+?` from list focus refocuses chat, and `Esc` closes chat from either focus. On narrower terminals (`< 100` columns), `chat Claude` falls back to a centered overlay with chat focus locked until closed with `Esc` (`Tab` is disabled). Mouse clicks and scroll wheel are supported in the lists and in the chat panel.

### Keybindings

The on-screen footer displays highlighted key chips followed by their Indonesian labels (for example, `Spasi` followed by `Pilih (seleksi)`). On macOS, `Ctrl` is the default modifier (`Cmd`/`SUPER` is also accepted if forwarded by your terminal).

| Key | Footer label | Action |
| --- | --- | --- |
| `↑` / `↓` or `k` / `j` | `Gerak di panel aktif` | Move in active panel (`kategori`/`temuan`); also scrolls `konfirmasi` (with `PgUp`/`PgDn`) |
| `←` / `→` | `Pindah panel (kategori/temuan)` | Focus `kategori` (`←`) or `temuan` (`→`) |
| `Tab` / `Shift+Tab` | `Kategori` | Cycle categories without changing focus; while `chat Claude` is open in wide layout (`>= 100` cols), `Tab` switches focus between `chat Claude` and `temuan` |
| `Space` (`Spasi`) | `Pilih (seleksi)` | Toggle checkbox (only when `temuan` is focused) |
| `Ctrl+A` | `Pilih semua aman` | Select all `AMAN` items in the active category |
| `Ctrl+C` | `Bersihkan` | Open `konfirmasi` (`y` proceeds; any other non-scroll key cancels) |
| `Ctrl+D` | `Dry-run` | Toggle `DRY-RUN` / `HAPUS SUNGGUHAN` |
| `Shift+?` | `Chat dengan AI` | Open `chat Claude` (or refocus it from the list while open): `Enter` send, `↑`/`↓` scroll, `Esc` close from either focus, `Ctrl+Delete`/`Ctrl+Backspace`/`Ctrl+H` clear, `Tab` switch focus in wide layout |
| `Ctrl+R` | `Pindai` | Rescan and re-check Claude status |
| `Ctrl+Q` | `Keluar` | Quit from any screen |

In the post-clean report dialog (`hasil`), press any key to return to the main list (`Ctrl+Q` still quits). Disk space is freed only after you empty Trash.

## Customization

Run `sapujagat --init` to create `~/.config/sapujagat/config.toml` (see [config.example.toml](config.example.toml)). Omitted sections or fields fall back to defaults, and unknown fields or typos are rejected on startup.

- `dry_run` — `true` (default) or `false`.
- `[theme]` — `preset` (`"catppuccin-mocha"`, `"gruvbox"`, or `"terminal"`) and optional `accent` color (for example `"#a6e3a1"`).
- `[keys]` — `modifier` (`"Ctrl"` or `"Cmd"`) and single-character bindings (`quit`, `up`, `down`, `toggle`, `select_safe`, `clean`, `dry_run`, `rescan`, `ask`).
- `[ai]` — `enabled` (`true` by default) and `command` (`"claude"` by default).
- `[rules]` — `disable` (built-in rule IDs to hide, e.g. `["yarn", "pip"]`) and `[[rules.custom]]` (`name`, `path`, optional `note`).

## Safety

Every built-in finding has a hardcoded safety level (`AMAN`, `CEK DULU`, `JANGAN`, `MANUAL`) defined in source — never by AI. Sapu Jagat starts in **`DRY-RUN`** mode, moves top-level entries to the OS Trash rather than permanently deleting them, and lists exact target paths in `konfirmasi` (requiring lowercase `y` to proceed).

Important limits:

- **Keystore detection is extension-only:** Only `.jks` and `.keystore` extensions are detected. Other key or credential formats (such as `.p12`, `.pfx`, `.pem`, or `.key`) are **not** detected.
- **Whole top-level entry is skipped:** A single `.jks` or `.keystore` file anywhere inside a top-level entry skips that entire top-level entry.
- **Custom folders can still be broad:** Custom rules (`Kustom`) refuse protected folders and entries containing `.git`, `.jks`, or `.keystore`, but other unprotected folders remain movable if configured.
- **Busy-app detection is incomplete:** Process checks (`pgrep -f`) run only after confirmation, only on selected built-in rules (not package caches or custom rules), and miss cases such as Simulator running without `Xcode.app` or `Xcode-beta.app`.

See [docs/SAFETY.md](docs/SAFETY.md) for full details on safety levels, Trash handling, protected folders, `pgrep` patterns, custom folder caveats, and AI CLI invocation.

## Chat with AI (optional)

Press `Shift+?` to open `chat Claude`, powered by your locally installed [Claude Code](https://code.claude.com/docs/en/setup) CLI using your own account and quota. When enabled, Sapu Jagat runs `claude auth status` on startup to show status in the header.

- **Side panel and narrow fallback:** At terminal widths `>= 100` columns, `chat Claude` opens as a right side panel (~38% wide) while `kategori`, `temuan`, and `penjelasan` remain visible. Use `Tab` (or mouse clicks) to switch focus between chat and the findings list while keeping draft input and syncing the chat title to the highlighted item; opening `konfirmasi` from list focus keeps chat open afterwards. Press `Esc` from either focus to close chat. Below `100` columns, chat falls back to a full centered overlay with chat focus locked (`Tab` is disabled until closed with `Esc`).
- **What is sent:** Your question, metadata of the highlighted finding (name, `~/` paths, size, safety level, note), and up to the last 6 successful Q&A turns (each previous answer truncated to 1,500 characters). File contents are never read or sent, and Claude Code tools, MCP servers, and session persistence are disabled (see [docs/SAFETY.md](docs/SAFETY.md#chat-with-ai-invocation-and-data-sent)).
- **How to disable:** Set `enabled = false` under `[ai]` in `~/.config/sapujagat/config.toml`. This skips `claude auth status`, hides the header indicator, and disables `Shift+?`.

## Platform status

- **macOS (Apple Silicon):** Tested with automated tests and dummy-data runs.
- **Linux (Debian, Red Hat, and derivatives):** Supported in code — including display-only `MANUAL` entries for APT, DNF, and DNF 5 caches (do not run Sapu Jagat with `sudo`) — but has **not** been tested yet.
- **CI:** Workflow is configured in [.github/workflows/ci.yml](.github/workflows/ci.yml), but CI has **not** run yet.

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
