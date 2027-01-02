mod ai;
mod app;
mod clean;
mod config;
mod disk;
mod guard;
mod listing;
mod preview;
mod rules;
mod scan;
mod select;
mod tree;
mod ui;
mod update;

#[cfg(test)]
mod english_test;

use app::App;
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use ratatui::crossterm::event::{KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::supports_keyboard_enhancement;
use ratatui::DefaultTerminal;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

const HELP: &str = "Sapu Jagat: terminal-based cleaner for macOS and Linux that explains first

USAGE
  sapujagat                  open the interactive terminal UI
  sapujagat --scan           print scan results only, without removing anything
  sapujagat --init           create ~/.config/sapujagat/config.toml
  sapujagat --version, -V    print version
  sapujagat --help, -h       print this help message

LEVELS
  SAFE    Rebuilt automatically by its tool; safe to clean.
  REVIEW  Removable, but with trade-offs; check the details first.
  KEEP    Shown for awareness only; never selected or removed.
  MANUAL  System-owned cache; run the suggested command yourself.

SAFETY
  Starts in dry-run mode (simulation only). Press Ctrl+D to toggle live run.
  Files are moved to Trash, never permanently deleted. Only y confirms.

KEYS
  Up/Down (k/j)   move cursor       Left/Right   switch panel
  Enter           open/preview      Space        select/unselect
  Ctrl+A          select all SAFE   Ctrl+C       clean selected
  Ctrl+D          toggle dry-run    Ctrl+R       rescan
  ?               chat with AI      Ctrl+Q       quit

CONFIG
  ~/.config/sapujagat/config.toml (run `sapujagat --init` to create one).

UPDATES
  On TUI startup, checks GitHub releases/latest via HEAD request (no user
  data sent, nothing downloaded). Set `[update] check = false` to disable.

PROJECT
  https://github.com/yumtaufikhidayat/sapujagat";

fn main() {
    if let Err(e) = run() {
        eprintln!("sapujagat: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("HOME is not set")?;
    if !home.is_absolute() || home.parent().is_none() {
        return Err("invalid HOME".into());
    }
    let config_path = home.join(".config/sapujagat/config.toml");
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("--help" | "-h") => println!("{HELP}"),
        Some("--version" | "-V") => println!("sapujagat {}", env!("CARGO_PKG_VERSION")),
        Some("--init") => {
            if config_path.exists() {
                return Err(format!("{} already exists, not overwritten", config_path.display()));
            }
            let dir = config_path.parent().ok_or("invalid config path")?;
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            std::fs::write(&config_path, config::EXAMPLE).map_err(|e| e.to_string())?;
            println!("Created: {}", config_path.display());
        }
        Some("--scan") => {
            for rule in config::load(&config_path)?.rules() {
                if let Some(i) = scan::scan_rule(&home, rule) {
                    println!(
                        "{:<9}{:>10}  {}",
                        i.rule.level.label(),
                        scan::human(i.bytes),
                        i.rule.name
                    );
                }
            }
        }
        Some(other) => return Err(format!("unknown option: {other}\n\n{HELP}")),
        None => {
            let mut app = App::new(config::load(&config_path)?, home);
            app.start_update_check();
            let terminal = ratatui::init();
            // Protokol keyboard modern: Ctrl+delete dan Cmd bisa dibedakan.
            let enhanced = supports_keyboard_enhancement().unwrap_or(false)
                && execute!(
                    io::stdout(),
                    PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
                )
                .is_ok();
            let result = execute!(io::stdout(), EnableMouseCapture).and_then(|()| event_loop(terminal, app));
            if enhanced {
                let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
            }
            let _ = execute!(io::stdout(), DisableMouseCapture);
            ratatui::restore();
            result.map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn event_loop(mut terminal: DefaultTerminal, mut app: App) -> io::Result<()> {
    while !app.quit {
        app.tick();
        let mut areas = None;
        terminal.draw(|f| areas = Some(ui::draw(f, &app)))?;
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key),
            Event::Mouse(mouse) => {
                if let Some(areas) = areas.as_ref() {
                    app.on_mouse(mouse, areas);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::HELP;

    #[test]
    fn help_starts_with_brand_name_and_keeps_lowercase_cli_usage() {
        let mut lines = HELP.lines();
        let first = lines.next().expect("HELP must have a first line");
        assert!(
            first.starts_with("Sapu Jagat:"),
            "first line of HELP must start with \"Sapu Jagat:\", got: {first:?}"
        );

        let usage_lines: Vec<&str> = lines
            .skip_while(|line| line.trim() != "USAGE")
            .skip(1)
            .take_while(|line| !line.trim().is_empty())
            .collect();
        assert!(!usage_lines.is_empty(), "HELP must contain usage lines");
        for line in usage_lines {
            assert_eq!(
                line.split_whitespace().next(),
                Some("sapujagat"),
                "usage line must use lowercase command `sapujagat`, got: {line:?}"
            );
        }
    }

    fn help_section(heading: &str) -> Vec<&'static str> {
        HELP.lines()
            .skip_while(|line| line.trim() != heading)
            .skip(1)
            .take_while(|line| !line.trim().is_empty())
            .collect()
    }

    #[test]
    fn help_respects_width_length_and_no_em_dash() {
        assert!(!HELP.contains('\u{2014}'), "HELP must not contain em dashes");
        let line_count = HELP.lines().count();
        assert!(
            line_count <= 45,
            "HELP must stay under about 45 lines, got {line_count}"
        );
        for (idx, line) in HELP.lines().enumerate() {
            let len = line.chars().count();
            assert!(len <= 80, "HELP line {} exceeds 80 chars ({len}): {line:?}", idx + 1);
        }
    }

    #[test]
    fn help_documents_usage_with_short_flags_and_explanations() {
        let usage = help_section("USAGE");
        assert!(!usage.is_empty(), "HELP must have a USAGE section");
        for line in &usage {
            assert_eq!(
                line.split_whitespace().next(),
                Some("sapujagat"),
                "every USAGE line must start with `sapujagat`, got: {line:?}"
            );
        }
        let has_explanation = |line: &str| line.split_whitespace().skip(1).any(|w| !w.starts_with('-'));
        let find_line = |needle: &str| {
            usage
                .iter()
                .copied()
                .find(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("USAGE must include {needle:?}:\n{HELP}"))
        };

        assert!(
            usage.iter().any(|l| {
                let mut words = l.split_whitespace();
                words.next() == Some("sapujagat") && words.next().is_some_and(|w| !w.starts_with('-'))
            }),
            "USAGE must document bare `sapujagat` with an explanation:\n{HELP}"
        );
        let scan_line = find_line("--scan");
        assert!(has_explanation(scan_line), "explain --scan: {scan_line:?}");
        let init_line = find_line("--init");
        assert!(has_explanation(init_line), "explain --init: {init_line:?}");

        let version_line = find_line("--version");
        assert!(
            version_line.contains("-V"),
            "USAGE --version line must include short flag -V: {version_line:?}"
        );
        assert!(
            has_explanation(version_line),
            "USAGE --version line must include a short explanation: {version_line:?}"
        );

        let help_line = find_line("--help");
        assert!(
            help_line.contains("-h"),
            "USAGE --help line must include short flag -h: {help_line:?}"
        );
        assert!(
            has_explanation(help_line),
            "USAGE --help line must include a short explanation: {help_line:?}"
        );
    }

    #[test]
    fn help_documents_levels_safety_keys_config_updates_and_url() {
        let levels = help_section("LEVELS");
        assert_eq!(
            levels.len(),
            4,
            "LEVELS section must have 4 lines (SAFE, REVIEW, KEEP, MANUAL), got:\n{HELP}"
        );
        for (line, expected) in levels.iter().zip(["SAFE", "REVIEW", "KEEP", "MANUAL"]) {
            assert_eq!(
                line.split_whitespace().next(),
                Some(expected),
                "LEVELS line must start with {expected}, got: {line:?}"
            );
            assert!(
                line.split_whitespace().count() >= 3,
                "LEVELS line for {expected} must include a description: {line:?}"
            );
        }

        let safety = help_section("SAFETY").join("\n");
        assert!(!safety.is_empty(), "HELP must have a SAFETY section:\n{HELP}");
        let safety_lower = safety.to_lowercase();
        assert!(
            safety_lower.contains("dry-run"),
            "SAFETY must mention dry-run:\n{safety}"
        );
        assert!(safety.contains("Ctrl+D"), "SAFETY must mention Ctrl+D:\n{safety}");
        assert!(safety.contains("Trash"), "SAFETY must mention Trash:\n{safety}");
        assert!(
            safety_lower.contains("confirm") && safety.contains('y'),
            "SAFETY must mention y confirms:\n{safety}"
        );

        let keys = help_section("KEYS").join("\n");
        assert!(!keys.is_empty(), "HELP must have a KEYS section:\n{HELP}");
        for binding in ["Space", "Ctrl+C", "Ctrl+Q"] {
            assert!(
                keys.contains(binding),
                "KEYS must mention real key binding {binding:?}:\n{keys}"
            );
        }

        let config = help_section("CONFIG").join("\n");
        assert!(
            config.contains("~/.config/sapujagat/config.toml"),
            "CONFIG section must show ~/.config/sapujagat/config.toml:\n{HELP}"
        );

        let updates = help_section("UPDATES").join("\n");
        assert!(!updates.is_empty(), "HELP must have an UPDATES section:\n{HELP}");
        assert!(
            updates.contains("[update]") && updates.contains("check = false"),
            "UPDATES must explain how to disable with `[update] check = false`:\n{updates}"
        );
        let updates_lower = updates.to_lowercase();
        assert!(
            updates_lower.contains("github") || updates_lower.contains("releases"),
            "UPDATES must state what is requested:\n{updates}"
        );

        assert!(
            HELP.contains("https://github.com/yumtaufikhidayat/sapujagat"),
            "HELP must include the project URL:\n{HELP}"
        );
    }

    #[test]
    fn main_starts_update_check_only_on_interactive_tui_path() {
        let source = include_str!("main.rs");
        let non_test = source.split_once("mod tests {").map_or(source, |(head, _)| head);
        let run_body = non_test
            .split_once("fn run()")
            .and_then(|(_, rest)| rest.split_once("fn event_loop"))
            .map(|(body, _)| body)
            .expect("main.rs must contain fn run() before fn event_loop");

        let (before_none, interactive_arm) = run_body
            .split_once("None =>")
            .expect("fn run() must have a `None =>` interactive TUI arm");

        assert!(
            !before_none.contains("start_update_check"),
            "non-interactive CLI paths (--help, --version, --init, --scan) must not call start_update_check"
        );
        assert!(
            interactive_arm.contains("start_update_check"),
            "interactive TUI path (`None =>`) must call start_update_check"
        );
    }
}
