use crate::rules::{self, Level, Rule};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub dry_run: bool,
    pub theme: Theme,
    pub keys: Keys,
    pub ai: Ai,
    pub update: Update,
    pub rules: RuleConfig,
}

impl Default for Config {
    fn default() -> Self {
        // Mulai dengan dry-run supaya percobaan pertama tidak menghapus apa pun.
        Self {
            dry_run: true,
            theme: Theme::default(),
            keys: Keys::default(),
            ai: Ai::default(),
            update: Update::default(),
            rules: RuleConfig::default(),
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub preset: String,
    pub accent: Option<String>,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            preset: "catppuccin-mocha".into(),
            accent: None,
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Keys {
    /// Tulisan pengubah di layar: "Ctrl" atau "Cmd". Keduanya sama-sama diterima.
    pub modifier: String,
    pub quit: char,
    pub up: char,
    pub down: char,
    pub toggle: char,
    pub select_safe: char,
    pub clean: char,
    pub dry_run: char,
    pub rescan: char,
    pub ask: char,
}

impl Default for Keys {
    fn default() -> Self {
        Self {
            modifier: "Ctrl".into(),
            quit: 'q',
            up: 'k',
            down: 'j',
            toggle: ' ',
            select_safe: 'a',
            clean: 'c',
            dry_run: 'd',
            rescan: 'r',
            ask: '?',
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Ai {
    pub enabled: bool,
    pub command: String,
    pub model: String,
    pub share_listing: bool,
}

impl Default for Ai {
    fn default() -> Self {
        Self {
            enabled: true,
            command: "claude".into(),
            model: "sonnet".into(),
            share_listing: true,
        }
    }
}

#[derive(Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Update {
    pub check: bool,
}

impl Default for Update {
    fn default() -> Self {
        Self { check: true }
    }
}

#[derive(Deserialize, Debug, Default)]
#[serde(default, deny_unknown_fields)]
pub struct RuleConfig {
    pub disable: Vec<String>,
    pub custom: Vec<Custom>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Custom {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub note: String,
}

pub fn load(path: &Path) -> Result<Config, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

impl Config {
    pub fn rules(&self) -> Vec<Rule> {
        let mut all = rules::builtin();
        all.retain(|r| !self.rules.disable.contains(&r.id));
        all.extend(self.rules.custom.iter().map(|c| Rule {
            // Awalan supaya tidak pernah bentrok dengan id bawaan.
            id: format!("custom:{}:{}", c.name, c.path),
            category: "Custom".into(),
            name: c.name.clone(),
            path: c.path.trim_start_matches("~/").into(),
            // Aturan buatan sendiri tidak pernah otomatis dianggap aman.
            level: Level::Cek,
            note: c.note.clone(),
            busy: None,
        }));
        all
    }
}

pub const EXAMPLE: &str = include_str!("../config.example.toml");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_parses() {
        let cfg: Config = toml::from_str(EXAMPLE).unwrap();
        assert!(cfg.dry_run);
        assert_eq!(cfg.rules().len(), rules::builtin().len());
    }

    #[test]
    fn partial_config_keeps_safe_defaults() {
        let cfg: Config = toml::from_str("[theme]\npreset = \"gruvbox\"").unwrap();
        assert!(cfg.dry_run);
        assert_eq!(cfg.keys.quit, 'q');
    }

    #[test]
    fn typo_is_rejected() {
        assert!(toml::from_str::<Config>("dryrun = false").is_err());
    }

    #[test]
    fn ai_share_listing_defaults_true_parses_false_and_is_documented_in_example() {
        assert!(Config::default().ai.share_listing);
        let cfg: Config = toml::from_str("[ai]\nshare_listing = false").unwrap();
        assert!(!cfg.ai.share_listing);
        assert!(
            EXAMPLE.contains("share_listing"),
            "config.example.toml harus mendokumentasikan share_listing"
        );
        let ex: Config = toml::from_str(EXAMPLE).unwrap();
        assert!(ex.ai.share_listing);
    }

    #[test]
    fn example_share_listing_comment_does_not_mention_consent() {
        let ai_section = EXAMPLE
            .split("\n[ai]")
            .nth(1)
            .and_then(|s| s.split("\n[").next())
            .expect("bagian [ai] harus ada di config.example.toml")
            .to_lowercase();
        for forbidden in ["konfirmasi", "persetujuan", "consent", "confirmation"] {
            assert!(
                !ai_section.contains(forbidden),
                "komentar share_listing di config.example.toml tidak boleh menyebut '{forbidden}':\n{ai_section}"
            );
        }
    }

    #[test]
    fn ai_model_defaults_to_sonnet_accepts_custom_or_empty_and_is_documented_in_example() {
        assert_eq!(Config::default().ai.model, "sonnet");

        let omitted: Config = toml::from_str("[ai]\nenabled = true\n").unwrap();
        assert_eq!(omitted.ai.model, "sonnet");

        let custom: Config = toml::from_str("[ai]\nmodel = \"haiku\"\n").unwrap();
        assert_eq!(custom.ai.model, "haiku");

        let empty: Config = toml::from_str("[ai]\nmodel = \"\"\n").unwrap();
        assert_eq!(empty.ai.model, "");

        let blank: Config = toml::from_str("[ai]\nmodel = \"   \"\n").unwrap();
        assert_eq!(blank.ai.model, "   ");

        let ai_section = EXAMPLE
            .split("\n[ai]")
            .nth(1)
            .and_then(|s| s.split("\n[").next())
            .expect("bagian [ai] harus ada di config.example.toml")
            .to_lowercase();
        for required in ["model", "sonnet", "haiku"] {
            assert!(
                ai_section.contains(required),
                "bagian [ai] di config.example.toml harus mendokumentasikan '{required}':\n{ai_section}"
            );
        }
        assert!(
            (ai_section.contains("empty") || ai_section.contains("\"\"")) && ai_section.contains("default"),
            "bagian [ai] di config.example.toml harus menjelaskan nilai kosong = default Claude:\n{ai_section}"
        );

        let ex: Config = toml::from_str(EXAMPLE).unwrap();
        assert_eq!(ex.ai.model, "sonnet");
    }

    #[test]
    fn update_check_defaults_true_parses_false_and_rejects_unknown_fields() {
        assert!(Config::default().update.check);

        let omitted: Config = toml::from_str("[theme]\npreset = \"gruvbox\"\n").unwrap();
        assert!(omitted.update.check);

        let disabled: Config = toml::from_str("[update]\ncheck = false\n").unwrap();
        assert!(!disabled.update.check);

        let enabled: Config = toml::from_str("[update]\ncheck = true\n").unwrap();
        assert!(enabled.update.check);

        assert!(toml::from_str::<Config>("[update]\nunknown = true\n").is_err());
    }
}
