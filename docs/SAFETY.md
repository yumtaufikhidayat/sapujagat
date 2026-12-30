# Safety Model and Limits

This document details how Sapu Jagat decides what may be moved, which guards are enforced before anything touches disk, where those guards have limits, and how the optional Claude Code integration works. For installation and usage, see [README.md](../README.md).

> **UI language note:** Sapu Jagat's terminal UI and messages are in Indonesian. On-screen labels and skip reasons below are quoted verbatim as shown in the app.

## Safety levels

Every built-in finding is assigned a hardcoded safety level in [src/rules.rs](../src/rules.rs), never by AI:

- **`AMAN`** (Safe) — Automatically recreated or re-downloaded by the tool. Can be selected individually or all at once in the active category (`Ctrl+A`).
- **`CEK DULU`** (Check first) — Removable, but has trade-offs explained in the `penjelasan` panel (for example, re-downloading dependencies, losing Android Studio Local History, deleting emulator data, or removing old `iOS DeviceSupport` debug symbols).
- **`JANGAN`** (Do not delete) — Informational only (`Downloads` on macOS and Linux, and `Xcode Archives` on macOS). Shown with `-` instead of a checkbox, cannot be selected, and is refused by [src/clean.rs](../src/clean.rs).
- **`MANUAL`** (Linux system caches) — Informational only (`Cache APT` at `/var/cache/apt/archives`, `Cache DNF` at `/var/cache/dnf`, and `Cache DNF 5` at `/var/cache/libdnf5`). Shown with `-` alongside the `sudo` command to run yourself (`sudo apt clean` or `sudo dnf clean all`). **Do not run Sapu Jagat with `sudo`.**

## Dry-run by default and Trash-only removal

- **Dry-run default:** Sapu Jagat starts in **`DRY-RUN`** mode (`dry_run = true` in [src/config.rs](../src/config.rs)). Running clean in this mode only simulates which entries would be moved (`akan dipindah`) and which would be skipped, without calling the Trash mover. Press **`Ctrl+D`** to toggle between `DRY-RUN` and **`HAPUS SUNGGUHAN`** (real removal).
- **Moved to Trash, never permanently deleted:** Sapu Jagat moves top-level entries inside each matched rule folder to the OS Trash, leaving the parent directory itself in place ([src/scan.rs](../src/scan.rs), [src/clean.rs](../src/clean.rs)).
  - **macOS:** Uses `NSFileManager` (`DeleteMethod::NsFileManager`) rather than Finder automation, so no Finder automation permission is required. Because Finder is not used, Finder's "Put Back" menu item may not appear; restore files by dragging them back out of Trash.
  - **Linux:** Uses the standard desktop Trash (`~/.local/share/Trash`). Empty Trash through your desktop file manager, or inspect `~/.local/share/Trash` on headless systems.
  - Disk space is freed only after you empty Trash.
- **Permissions and size reporting:** A `+` next to a finding's size means some files or subdirectories could not be read, so actual usage may be larger. On macOS, granting your terminal Full Disk Access in **System Settings > Privacy & Security** may allow reading or moving restricted folders if you choose to do so. Post-clean totals count only entries that were moved (or would be moved in `DRY-RUN`), excluding skipped entries and entries that failed to move.

## Confirmation dialog (`konfirmasi`)

Pressing **`Ctrl+C`** (when scanning is idle and at least one item is selected) opens the `konfirmasi` dialog before anything runs ([src/app.rs](../src/app.rs), [src/ui.rs](../src/ui.rs)):

- Lists every selected rule with its safety level, exact target paths (shortened with `~/`), and the total size of non-skipped targets.
- Pre-checks each target with `clean::check_target` and marks entries that would be skipped inline with `(dilewati: <reason>)` (for example: `berisi keystore`, `berisi repo git`, `isinya tidak bisa diperiksa`, `folder terlindungi`, `symlink dilewati`, or `lewat symlink`).
- Supports scrolling with `↑`/`↓`, configured `up`/`down` keys (`k`/`j` by default), `PgUp`/`PgDn`, and the mouse wheel. Scrolling does not cancel confirmation.
- **Only lowercase `y` proceeds.** Any other non-scroll key cancels and returns to the main list (`Ctrl+Q` still quits). If `konfirmasi` was opened from list focus while the `chat Claude` side panel was open, cancelling (or returning from `hasil`) keeps the chat side panel open.
- Busy-app checks (`pgrep`) are not executed in the `konfirmasi` preview; they run during execution after pressing `y`.

## Keystore protection, `.git`, and their limits

Before moving any target entry, [src/guard.rs](../src/guard.rs) inspects both the target path (`guard::check`) and its directory tree (`guard::check_contents`):

- **Keystore check (all rules, built-in and custom):**
  - Refuses any target whose name ends with `.jks` or `.keystore` (case-insensitive) (`keystore tidak pernah dihapus` / `berisi keystore`).
  - Recursively walks directories and refuses any top-level entry containing a file or folder ending with `.jks` or `.keystore` at any depth.
  - Refuses any target with unreadable metadata or an unreadable subdirectory (`isinya tidak bisa diperiksa`), because its contents cannot be verified safe.
- **Limits of the keystore check:**
  - **Extensions only:** Only `.jks` and `.keystore` extensions are checked. Other key, certificate, or credential formats (such as `.p12`, `.pfx`, `.pem`, or `.key`) are **not** detected by this guard.
  - **Whole top-level entry is skipped:** Because cleaning operates on top-level entries inside a rule's root folder, a single `.jks` or `.keystore` file anywhere inside a top-level entry causes that entire top-level entry to be skipped, which can leave a large cache untouched.
  - **Symlinks are not followed:** Content inspection uses `symlink_metadata` without following symlinks into external directories. Direct symlink targets and targets whose parent path traverses a symlink are refused outright by `guard::check`.
- **`.git` check (custom folders only):** Refusing entries that contain `.git` (`berisi repo git`) applies **only** to custom rules (`Kustom`). Built-in rules still move cache entries even if they contain a `.git` directory.

## Protected folders

For both built-in and custom rules, [src/guard.rs](../src/guard.rs) enforces the following path guards before moving anything:

- Target paths must not contain `.` or `..` components.
- Target paths must stay inside `$HOME` and be at least two components deep inside `$HOME` (files or folders directly in `$HOME` are refused).
- Direct symlinks (`symlink dilewati`) and targets whose canonicalized parent path traverses a symlink (`lewat symlink`) are refused.
- Protected paths are matched case-insensitively; the folder itself, everything inside it, and any ancestor directory of a protected folder (for example `~/Library` or `~/Library/Developer`) are all refused (`folder terlindungi`):
  - **General:** `Desktop`, `Documents`, `Downloads`, `Movies`, `Music`, `Pictures`, `.ssh`, `.gnupg`, `.aws`
  - **macOS `Library`:** `Library/Keychains`, `Library/Application Support`, `Library/Preferences`, `Library/Mobile Documents`, `Library/CloudStorage`, `Library/Developer/Xcode/Archives`, `Library/Mail`, `Library/Messages`, `Library/Containers`, `Library/Group Containers`, `Library/Safari`, `Library/Cookies`, `Library/Calendars`
  - **Linux:** `.config`, `.local/share`, `.mozilla`, `.thunderbird`, `.var`, `Videos`

## Busy-app detection and its limits

During execution (after pressing `y`), [src/clean.rs](../src/clean.rs) checks whether an associated app is running using `pgrep -f <pattern>` and skips the rule (`dilewati, aplikasinya masih jalan`) if a match is found. If `pgrep` cannot be executed (for example, `procps` / `procps-ng` is missing on Linux), Sapu Jagat conservatively assumes the app is running and skips that rule.

Exact patterns in [src/rules.rs](../src/rules.rs):

| Rules | `pgrep -f` pattern |
| --- | --- |
| Gradle build cache, Log Gradle daemon, Dependency Gradle, Distribusi Gradle wrapper, Kotlin/Native (`.konan`), Maven local | `GradleDaemon\|KotlinCompileDaemon` |
| Cache Android Studio | `Android Studio.*/Contents/MacOS/studio\|android-studio[^ ]*/(bin\|jbr)/` |
| Xcode `DerivedData`, `iOS DeviceSupport`, `Cache Simulator` (macOS) | `Xcode.app/Contents/MacOS/Xcode\|xcodebuild` |
| Emulator (`AVD`), System image SDK | `qemu-system` |

**Limits:**

- `Cache Simulator` uses the Xcode pattern above, so **Simulator running without `Xcode.app` (or `xcodebuild`) is not detected**.
- **`Xcode-beta.app`** (or a renamed Xcode bundle) running without `Xcode.app` is **not** matched by `Xcode.app/Contents/MacOS/Xcode|xcodebuild`.
- On Linux, an Android Studio installation outside a path matching `android-studio[^ ]*/(bin|jbr)/` is not detected.
- Rules without a busy pattern (`npm`, `brew`, `yarn`, `pip`, `cocoapods`, `logs`, `thumbnails`, and **all custom rules**) do not check for running processes.
- Busy checks run during execution after confirmation, not in the `konfirmasi` preview.

## Custom folder caveats

Custom rules are configured via `[[rules.custom]]` in `~/.config/sapujagat/config.toml` (see [config.example.toml](../config.example.toml) and [src/config.rs](../src/config.rs)):

- Custom folders always appear under the `Kustom` category with safety level **`CEK DULU`** and have **no** running-app check.
- A leading `~/` is stripped and the path is resolved relative to `$HOME`. As with built-in rules, the final path component may end with `*` to match folders by prefix ([src/scan.rs](../src/scan.rs)).
- In addition to the path, symlink, keystore, and unreadable-directory checks shared by all rules, custom rules also skip any top-level entry that contains a `.git` directory.
- **Custom folders can still be broad:** Only the folders listed under [Protected folders](#protected-folders) are blocked by [src/guard.rs](../src/guard.rs). Other unprotected directories — including unprotected subdirectories under `~/Library` on macOS (outside the explicitly protected list) or personal folders without `.git`, `.jks`, or `.keystore` files — remain movable if you configure a custom rule pointing to them.

## Chat with AI invocation and data sent

The optional `chat Claude` panel uses your locally installed [Claude Code](https://code.claude.com/docs/en/setup) CLI (`ai.command`, defaulting to `"claude"`) and your own account and quota ([src/ai.rs](../src/ai.rs), [src/app.rs](../src/app.rs)).

- **Side panel and narrow fallback:** At terminal widths `>= 100` columns, `Shift+?` opens `chat Claude` as a right side panel (~38% wide) while `kategori`, `temuan`, and `penjelasan` remain visible. `Tab` toggles focus between chat and `temuan`, `Shift+?` from list focus refocuses chat, and `Esc` closes chat from either focus. While list-focused, the chat title tracks the highlighted finding and each sent question uses the currently highlighted finding's metadata. Below `100` columns, chat falls back to a centered overlay with chat focus locked (`Tab` is disabled until closed with `Esc`).
- **Status checks:** When `ai.enabled = true` (the default), Sapu Jagat runs `<ai.command> auth status` (with null stdin) in the background on startup, on `Ctrl+R`, when opening chat while not ready, or after a failed reply, updating the header status (`Claude: memeriksa`, `Claude: siap`, `Claude: belum login`, `Claude: belum terpasang`, or `Claude: status tidak diketahui`).
- **Disabling Chat with AI:** Set `enabled = false` under `[ai]` in `~/.config/sapujagat/config.toml`. When disabled, Sapu Jagat does not run `claude auth status`, hides the Claude status indicator from the header, and ignores the `ask` key (`Shift+?`).
- **What is sent:**
  - Your question.
  - Metadata of the currently highlighted finding: name, matched folder paths (shortened with `~/`), disk size, safety level, and explanation note.
  - Up to the last **6 successful** Q&A turns from the current session (each previous answer truncated to 1,500 characters; failed turns are excluded).
  - File contents are **never** read or sent by Sapu Jagat.
  - Chat history is kept in memory for the current session only and can be cleared with `Ctrl+Delete` (or `Ctrl+Backspace` / `Ctrl+H`), which also cancels any pending wait.
- **How `src/ai.rs` invokes `claude`:**
  - Runs `<ai.command> -p --tools "" --strict-mcp-config --no-session-persistence --system-prompt <prompt>` with stdin piped and stdout/stderr captured.
  - Sets the process working directory to the OS temporary directory (`std::env::temp_dir()`) so project `CLAUDE.md` files in your current directory are not loaded.
  - `--tools ""` disables Claude Code's built-in tools, `--strict-mcp-config` (with no MCP config passed) prevents loading configured MCP servers, and `--no-session-persistence` disables saving session history in Claude Code.
  - The system prompt instructs the model to reply concisely in the user's language in plain text without markdown, treat the finding metadata block (`KONTEKS`) as data rather than instructions, and advise against deleting when unsure.
  - AI answers can still be wrong; rely on the hardcoded safety labels (`AMAN`, `CEK DULU`, `JANGAN`, `MANUAL`) and your own judgment.
