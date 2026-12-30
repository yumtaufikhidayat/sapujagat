# Safety Model and Limits

This document details how Sapu Jagat decides what may be moved, which guards are enforced before anything touches disk, where those guards have limits, and how the optional Claude Code integration works. For installation and usage, see [README.md](../README.md).

> **UI language note:** Sapu Jagat's terminal UI and messages are in Indonesian. On-screen labels and skip reasons below are quoted verbatim as shown in the app.

## Safety levels

Every built-in finding is assigned a hardcoded safety level in [src/rules.rs](../src/rules.rs), never by AI:

- **`AMAN`** (Safe) — Automatically recreated or re-downloaded by the tool. Can be selected individually or toggled all at once in the active category (`Ctrl+A` selects all `AMAN` items in the active category, or deselects only those `AMAN` items when all are already selected, preserving `CEK DULU` items and selections in other categories).
- **`CEK DULU`** (Check first) — Removable, but has trade-offs explained in the `penjelasan` panel (for example, re-downloading dependencies, losing Android Studio Local History, deleting emulator data, or removing old `iOS DeviceSupport` debug symbols).
- **`JANGAN`** (Do not delete) — Informational only (`Downloads` on macOS and Linux, and `Xcode Archives` on macOS). Shown with `-` instead of a checkbox, cannot be selected, and is refused by [src/clean.rs](../src/clean.rs).
- **`MANUAL`** (Linux system caches) — Informational only (`Cache APT` at `/var/cache/apt/archives`, `Cache DNF` at `/var/cache/dnf`, and `Cache DNF 5` at `/var/cache/libdnf5`). Shown with `-` alongside the `sudo` command to run yourself (`sudo apt clean` or `sudo dnf clean all`). **Do not run Sapu Jagat with `sudo`.**

## Dry-run by default and Trash-only removal

- **Dry-run default:** Sapu Jagat starts in **`DRY-RUN`** mode (`dry_run = true` in [src/config.rs](../src/config.rs)). Running clean in this mode only simulates which entries would be moved (`akan dipindah`) and which would be skipped, without calling the Trash mover. Press **`Ctrl+D`** to toggle between `DRY-RUN` and **`HAPUS SUNGGUHAN`** (real removal). Footer labels dynamically reflect the next action (`Matikan dry-run` / `Nyalakan dry-run`, `Pilih semua aman` / `Batal pilih aman`, `Buka` / `Tutup` on expandable rows in `temuan`, and `Pilih` / `Batal pilih` only on finding rows in `temuan`, hidden on child/status rows and while `kategori` is focused) while keeping footer row height stable.
- **Tree in `temuan` ([src/tree.rs](../src/tree.rs), [src/app.rs](../src/app.rs), [src/ui.rs](../src/ui.rs)):** Pressing `Enter` or clicking `▸`/`▾` on a finding or folder expands/collapses a tree (`finding > folders > files` to any depth, with a root-folder level first when a finding matches multiple roots) with no entry cap. Child rows inherit the finding's safety label, compute disk sizes in a background thread (showing `memindai...`, `tidak bisa dibaca`, or `kosong` status rows as needed), and inspect entries via `symlink_metadata` so symlinks are marked `(symlink)` and never followed or expanded. Highlighting a child node displays its inherited safety label, full `~/` path (character-wrapped), and size (`Ukuran: ...`) in `penjelasan`. Rows can be checked individually; see [Partial selection and file preview](#partial-selection-and-file-preview).
- **Moved to Trash, never permanently deleted:** Sapu Jagat moves what you checked inside each matched rule folder (whole top-level entries, or only the checked paths below them) to the OS Trash, leaving the rule folder itself in place ([src/scan.rs](../src/scan.rs), [src/clean.rs](../src/clean.rs)).
  - **macOS:** Uses `NSFileManager` (`DeleteMethod::NsFileManager`) rather than Finder automation, so no Finder automation permission is required. Because Finder is not used, Finder's "Put Back" menu item may not appear; restore files by dragging them back out of Trash.
  - **Linux:** Uses the standard desktop Trash (`~/.local/share/Trash`). Empty Trash through your desktop file manager, or inspect `~/.local/share/Trash` on headless systems.
  - Free disk space does not grow until you empty Trash yourself — Sapu Jagat has no empty-Trash feature. After a real run that moves at least one entry, the result dialog states how much was moved to Trash and reminds you that space is freed only after Trash is emptied (nothing is claimed if nothing was moved).
- **Disk usage indicator:** The second line of the header shows disk usage for the volume containing `$HOME`, read in a background thread via `df -Pk <home>` (without a shell) on startup and on rescan (including after a real clean) ([src/disk.rs](../src/disk.rs)). Free space comes from `df`'s `Available` column and used space is calculated as `total - free`, with warning (`>= 80%`) and danger (`>= 90%`) colours. Sizes throughout Sapu Jagat use 1024-based units (`KB`, `MB`, `GB`, `TB`), whereas macOS Finder uses 1000-based decimal units and may also include APFS purgeable space, so displayed numbers may differ from Finder. Because cleaning only moves items to Trash, reported free space does not grow until Trash is emptied.
- **Permissions and size reporting:** A `+` next to a finding's size means some files or subdirectories could not be read, so actual usage may be larger. On macOS, granting your terminal Full Disk Access in **System Settings > Privacy & Security** may allow reading or moving restricted folders if you choose to do so. Post-clean totals count only entries that were moved (or would be moved in `DRY-RUN`), excluding skipped entries and entries that failed to move.

## Partial selection and file preview

**Selection** ([src/select.rs](../src/select.rs), [src/clean.rs](../src/clean.rs)):

- Any finding, root, folder, or file in the tree can be checked, except in `JANGAN`/`MANUAL` findings, symlinks, and `.jks`/`.keystore` files. Only checked paths are moved; `konfirmasi`, dry-run, execution, and the report use the same set.
- A checked folder is moved as a whole. Unchecking something inside it replaces it with its other listed entries, so the parent is not moved and entries that appear afterwards are left alone. Checking all children individually never selects the parent.
- Every planned path is checked again right before it is moved (inside `HOME`, protected folders, no symlink in the path, keystore, `.git` for custom rules, readable). For a path below the first level, its whole top-level entry must also pass, so one keystore anywhere in that entry skips everything checked inside it. Paths outside the rule's folders are refused.
- Rescanning clears every selection.

**File preview** ([src/preview.rs](../src/preview.rs)):

- The preview pane is **open from the start** and follows the highlighted row, so **every file you move the cursor onto is read** and shown on screen, without pressing `Enter`. `Esc` closes it (close the chat first if it is open); `Enter` on a file row opens it again. On folders and findings it shows the item description only. It stays visible next to the chat. Each read is at most 64 KB in a background thread, read-only. Only regular files inside `HOME` are opened; symlinks (including in parent folders), FIFOs, and devices are refused, and the opened file must be the one that was checked.
- Control characters and text-direction overrides are removed. Binary files (NUL byte or invalid UTF-8) show information only.
- Contents are hidden for names matching the credential patterns used by the chat listing and for text containing `PRIVATE KEY-----`. Detection is by name and that one marker; other secrets inside ordinary files will be shown on your screen.
- Preview contents are never sent to Claude.

## What gets moved: the confirmation plan

([src/clean.rs](../src/clean.rs))

- Opening `konfirmasi` builds a plan of exact paths. Execution moves only paths in that plan that are not marked `dilewati`. The second check can only reject more; it never adds a target.
- Before moving, the list of names, types, and file identities under each path is compared with what it was at confirmation. If anything appeared, disappeared, or changed type, the path is skipped (`berubah sejak konfirmasi`). Folders that an app is still writing to may be skipped this way; open `konfirmasi` again. Changes to the *contents* of an existing file are not detected.
- **Unchecked wins across overlapping rules.** Each path belongs to the finding with the deepest folder that contains it, and it moves only if every such finding checked it. A checked folder that contains another finding's folder is split: only the rest moves, and the excluded part is listed as `milik temuan lain yang tidak dicentang`. `JANGAN` findings are never checked, so they always win. Rules hidden with `[rules] disable`, or with empty folders, are not findings and protect nothing.
- Only a plain lowercase `y` confirms; `Ctrl`, `Cmd`, or `Alt` with `y` cancels. If the check fails to finish, the confirmation is cancelled and nothing runs.
- The tree shows `[x]` for what you selected. Keystore and overlap skips are only shown in `konfirmasi`, which is the authoritative list.

- The result dialog says `Berhasil dipindah ke Trash` only when every planned path moved. If anything was skipped or failed it says `Sebagian dipindah ke Trash` or `Tidak ada yang dipindah` and lists each path with its reason. A dry-run is titled `Simulasi (dry-run)`.

### Remaining gap between check and move

The check and the move are separate steps, and the OS Trash call takes a path, not an open handle. A process that changes a folder in the short time after the last check and before the move (for example, adding a keystore or swapping a parent folder for a symlink) is not detected. The last check is done immediately before each move to keep that window small, but it cannot be closed. Close apps that write to the folders you are cleaning.

## Confirmation dialog (`konfirmasi`)

Pressing **`Ctrl+C`** (when scanning is idle and at least one item is selected) opens the `konfirmasi` dialog before anything runs ([src/tree.rs](../src/tree.rs), [src/app.rs](../src/app.rs), [src/ui.rs](../src/ui.rs)):

- Computes target sizes and guard checks (`clean::check_target`) in a background thread (`clean::plan`, shown by `tree::confirm_rules`), displaying `Menghitung...` until ready. While computing, pressing `y` does nothing; cancelling with another non-scroll key or quitting with `Ctrl+Q` still works.
- Renders each selected finding (safety level, total size of non-skipped targets, and name) with a per-finding tree (`├─` / `└─`) of its targets — grouped under `<~/root/>` branches with per-root non-skipped totals when a finding has multiple roots. Each target lists its full `~/` path, disk size, and inline `(dilewati: <reason>)` when skipped (for example: `berisi keystore`, `berisi repo git`, `isinya tidak bisa diperiksa`, `folder terlindungi`, `symlink dilewati`, or `lewat symlink`).
- Supports scrolling with `↑`/`↓`, configured `up`/`down` keys (`k`/`j` by default), `PgUp`/`PgDn`, and the mouse wheel. Scrolling does not cancel confirmation.
- **Only lowercase `y` proceeds (after computation completes).** Any other non-scroll key cancels and returns to the main list (`Ctrl+Q` still quits). If `konfirmasi` was opened from list focus while the `chat Claude` side panel was open, cancelling (or closing the result dialog) keeps the chat side panel open.
- Busy-app checks (`pgrep`) are not executed in the `konfirmasi` preview; they run during execution after pressing `y`. The moved scope and guards are unchanged from execution in [src/clean.rs](../src/clean.rs) and [src/guard.rs](../src/guard.rs).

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

The optional `chat Claude` panel uses your locally installed [Claude Code](https://code.claude.com/docs/en/setup) CLI (`ai.command`, defaulting to `"claude"`) and your own account and quota ([src/ai.rs](../src/ai.rs), [src/listing.rs](../src/listing.rs), [src/app.rs](../src/app.rs)).

- **Layout and focus:** See [Screen layout](../README.md#screen-layout). Each question uses the metadata of the finding highlighted in `temuan` when it is sent. Below `100` columns chat is a centered overlay that keeps focus until closed with `Esc`.
- **Input editing:** Move the cursor with `←/→`, jump to start/end with `Home/End` or `Ctrl+A/Ctrl+E` (the configured quit key keeps priority), jump by word with `Option+←/→` on macOS and `Alt+←/→` on Linux (as well as `Alt+b`/`Alt+f`), and edit with `Backspace` and forward delete (`Delete`, or `Fn+Delete` on Mac keyboards). `Ctrl+Delete` (or `Ctrl+Backspace` / `Ctrl+H`) clears chat history without modifying the draft, and cancels any pending wait. The input window scrolls to keep the cursor visible when the wrapped draft exceeds the visible rows.
- **Status checks:** When `ai.enabled = true` (the default), Sapu Jagat runs `<ai.command> --safe-mode --setting-sources "" auth status` (with null stdin, isolated working directory, and the environment variables below) in the background on startup, on `Ctrl+R`, when opening chat while not ready, on `Enter` in chat while blocked, or after a failed reply, updating the header status (`Claude: memeriksa`, `Claude: siap`, `Claude: belum login`, `Claude: belum terpasang`, or `Claude: status tidak diketahui`).
- **Sending is blocked when Claude cannot answer:** While the status is `belum login` or `belum terpasang`, `Enter` sends nothing and reads no folder listing; the typed text is kept. Run `claude` in another terminal and log in (no need to quit Sapu Jagat), press `Enter` to re-check, then `Enter` again to send. An unknown or still-running first check does not block. Sapu Jagat never starts a login itself.
- **Disabling Chat with AI:** Set `enabled = false` under `[ai]` in `~/.config/sapujagat/config.toml`. When disabled, Sapu Jagat does not run the status check, hides the Claude status indicator from the header, and ignores the `ask` key (`Shift+?`).
- **What is sent:**
  - Your question.
  - Metadata of the currently highlighted finding: name, matched folder paths (shortened with `~/`), disk size, safety level, and explanation note.
  - Up to the last **6 successful** Q&A turns from the current session (each previous answer truncated to 1,500 characters; failed turns are excluded).
  - When `ai.share_listing = true` (default), a redacted top-level content listing of the highlighted finding, included automatically (see below).
  - File contents are **never** read or sent by Sapu Jagat.
  - Chat history is kept in memory for the current session only.
- **Folder content listing ([src/listing.rs](../src/listing.rs), [src/app.rs](../src/app.rs)):**
  - **Automatic inclusion:** When `ai.share_listing = true` (default), pressing `Enter` sends immediately and automatically includes up to the **20 largest top-level entries** inside the highlighted finding's matched folder(s) (wrapped as untrusted data), sorted largest-first and rebuilt for every question in a background thread. Each row contains only the entry basename (control characters stripped, truncated to 100 characters), disk usage size, and UTC modified date (`YYYY-MM-DD`). When entries are included, a dim `+ daftar N isi terbesar` line under the user bubble shows how many entries were sent.
  - **Never listed:** `JANGAN` and `MANUAL` findings (for example `Downloads`), and entries reached through a symlinked rule folder.
  - **Contents never read, symlinks skipped:** `listing::build` inspects metadata only — file contents are never opened or read. Top-level symlinks are skipped, and disk usage traversal uses `symlink_metadata` without following nested symlinks.
  - **Sensitive-name redaction (name-based, not exhaustive):** Before truncation, entry names matching any of the following case-insensitive patterns in [src/listing.rs](../src/listing.rs) are replaced with `[nama disembunyikan]`:
    - **Extensions:** `.jks`, `.keystore`, `.p12`, `.pfx`, `.p8`, `.pem`, `.key`, `.cer`, `.crt`, `.mobileprovision`, `.ppk`
    - **Substrings:** `credential`, `secret`, `token`, `password`, `service-account`, `kubeconfig`
    - **Prefixes:** `.env`, `id_rsa`, `id_ed25519`, `id_ecdsa`, `id_dsa`
    - **Exact names:** `.netrc`, `.npmrc`, `.pgpass`, `google-services.json`
  - **Privacy and disabling:** Redaction is strictly name-based and **not exhaustive**, and entry names are visible to Claude without review — other filenames, project names, or sensitive entries that do not match the patterns above will be sent. If you do not want folder listings sent, set `share_listing = false` under `[ai]` in `~/.config/sapujagat/config.toml`.
- **Claude CLI isolation ([src/ai.rs](../src/ai.rs)) and consequences:**
  - **Private working directory:** Before every `status` or `ask` invocation, Sapu Jagat ensures `~/.cache`, `~/.cache/sapujagat`, and `~/.cache/sapujagat/claude` exist as real directories (not symlinks) owned by the `$HOME` owner and sets `~/.cache/sapujagat/claude` to mode `0700`. If `~/.cache/sapujagat/claude` or its parent directories (`~/.cache`, `~/.cache/sapujagat`) are symlinks, non-directories, not owned by the user, or cannot be restricted to `0700`, `claude` is **not executed** (status reports `Claude: status tidak diketahui` and chat returns an error).
  - **Exact flags and environment variables:**
    - Status check: `<ai.command> --safe-mode --setting-sources "" auth status` (null stdin).
    - Chat query: `<ai.command> -p --tools "" --strict-mcp-config --no-session-persistence --safe-mode --setting-sources "" --disable-slash-commands --system-prompt <prompt>` plus `--model <model>` when `ai.model` (trimmed) is non-empty (piped stdin, captured stdout/stderr; `--model` is omitted when `ai.model` is empty or whitespace-only so Claude Code uses its default).
    - Both invocations run with working directory `~/.cache/sapujagat/claude` and environment variables `CLAUDE_CODE_DISABLE_CLAUDE_MDS=1` and `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`.
    - There is no fallback that drops isolation flags if `claude` exits with an error.
  - **What is blocked:** Together, the private working directory, flags, and environment variables prevent Claude Code from loading your `CLAUDE.md`, `AGENTS.md`, hooks, settings, skills, plugins, MCP servers, slash commands, built-in tools, saved sessions, and auto-memory.
  - **Consequences and compatibility:**
    - User-level Claude Code settings (such as `model` or `env`) are still not loaded (`--setting-sources ""`), so the model is chosen via `[ai] model` in `~/.config/sapujagat/config.toml` (default `"sonnet"`, e.g. `"haiku"`, or `""` for Claude's default).
    - Admin-managed policy settings still apply.
    - Requires a Claude Code version that supports `--safe-mode` (verified only on Claude Code `2.1.358`, on macOS; older versions that do not recognize `--safe-mode` will fail rather than running unisolated).
  - **Quota and model error messages:** For recognized quota errors (`usage credit`, `usage limit`, `limit reached`, `hit your limit`, `credit balance`) or model errors (`issue with the selected model`, `model_not_found`, `invalid model`, or `not_found_error` with `model`), Sapu Jagat replaces raw CLI output with a short Indonesian message suggesting changing `ai.model` in `config.toml`: `Kuota untuk model <model> habis. Ganti ai.model di config.toml (mis. haiku) atau tunggu kuota pulih.` or `Model <model> tidak bisa dipakai. Ganti ai.model di config.toml (mis. sonnet atau haiku).` (`<model>` is shown as `default Claude` when `ai.model` is empty). Other failures are collapsed to one line and capped at 300 characters (`Claude Code gagal: <raw>`).
  - **Prompt and model limits:** The system prompt instructs the model to reply concisely in the user's language in plain text without markdown, treat `KONTEKS` and file listings as untrusted data rather than instructions, and advise against deleting when unsure. AI answers can still be wrong; rely on the hardcoded safety labels (`AMAN`, `CEK DULU`, `JANGAN`, `MANUAL`) and your own judgment.
