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

const HELP: &str = "Sapu Jagat: terminal-based cleaner for macOS and Linux

USAGE
  sapujagat              open the interactive terminal UI
  sapujagat --scan       print scan results only, without removing anything
  sapujagat --init       create ~/.config/sapujagat/config.toml
  sapujagat --version
  sapujagat --help";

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
            let app = App::new(config::load(&config_path)?, home);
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
            .filter(|line| !line.trim().is_empty())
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
}
