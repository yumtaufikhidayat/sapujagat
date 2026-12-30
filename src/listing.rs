use crate::scan::{self, Item};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub bytes: u64,
    pub modified: String,
}

const MAX_ENTRIES: usize = 20;
const MAX_NAME_CHARS: usize = 100;
const REDACTED: &str = "[nama disembunyikan]";

const SENSITIVE_EXTS: &[&str] = &[
    "jks",
    "keystore",
    "p12",
    "pfx",
    "p8",
    "pem",
    "key",
    "cer",
    "crt",
    "mobileprovision",
    "ppk",
];

const SENSITIVE_CONTAINS: &[&str] = &[
    "credential",
    "secret",
    "token",
    "password",
    "service-account",
    "kubeconfig",
];

const SENSITIVE_PREFIXES: &[&str] = &[".env", "id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"];

const SENSITIVE_EXACT: &[&str] = &[".netrc", ".npmrc", ".pgpass", "google-services.json"];

pub(crate) fn is_sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if SENSITIVE_EXACT.contains(&lower.as_str()) {
        return true;
    }
    if SENSITIVE_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    if SENSITIVE_CONTAINS.iter().any(|s| lower.contains(s)) {
        return true;
    }
    if let Some(ext) = Path::new(&lower).extension().and_then(|e| e.to_str()) {
        if SENSITIVE_EXTS.contains(&ext) {
            return true;
        }
    }
    false
}

fn sanitize_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    if is_sensitive(&cleaned) {
        return REDACTED.to_string();
    }
    cleaned.chars().take(MAX_NAME_CHARS).collect()
}

pub(crate) fn format_utc_date(time: SystemTime) -> String {
    let secs: i64 = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(0),
        Err(e) => {
            let d = e.duration();
            let s = i64::try_from(d.as_secs()).unwrap_or(0);
            if d.subsec_nanos() > 0 {
                -s - 1
            } else {
                -s
            }
        }
    };
    let days = secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

#[cfg(test)]
type BuildHook = std::sync::Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
fn build_hooks() -> &'static std::sync::Mutex<Vec<(std::path::PathBuf, BuildHook)>> {
    static HOOKS: std::sync::OnceLock<std::sync::Mutex<Vec<(std::path::PathBuf, BuildHook)>>> =
        std::sync::OnceLock::new();
    HOOKS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

#[cfg(test)]
pub struct BuildHookGuard {
    home: std::path::PathBuf,
}

#[cfg(test)]
impl Drop for BuildHookGuard {
    fn drop(&mut self) {
        if let Ok(mut hooks) = build_hooks().lock() {
            if let Some(pos) = hooks.iter().position(|(h, _)| h == &self.home) {
                hooks.remove(pos);
            }
        }
    }
}

#[cfg(test)]
pub fn on_build_for(home: impl Into<std::path::PathBuf>, f: impl Fn() + Send + Sync + 'static) -> BuildHookGuard {
    let home = home.into();
    build_hooks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((home.clone(), std::sync::Arc::new(f)));
    BuildHookGuard { home }
}

pub fn build(home: &Path, item: &Item) -> Vec<Entry> {
    #[cfg(test)]
    {
        let hook = build_hooks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(h, _)| h.as_path() == home)
            .map(|(_, f)| std::sync::Arc::clone(f));
        if let Some(hook) = hook {
            hook();
        }
    }
    let mut entries = Vec::new();
    // Isi folder JANGAN dan MANUAL tidak pernah dikirim.
    if !item.rule.level.removable() {
        return entries;
    }
    let real_home = home.canonicalize().ok();
    for target in &item.targets {
        // Folder aturan yang berupa symlink (atau lewat symlink) bisa menunjuk ke folder pribadi.
        let real = target.parent().and_then(|p| p.canonicalize().ok());
        let expected = target
            .parent()
            .and_then(|p| p.strip_prefix(home).ok())
            .zip(real_home.as_ref())
            .map(|(rel, home)| home.join(rel));
        if real.is_none() || real != expected {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(target) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(file_name) = target.file_name() else {
            continue;
        };
        let name = sanitize_name(&file_name.to_string_lossy());
        let bytes = scan::disk_usage(target, &mut false);
        let modified = meta
            .modified()
            .ok()
            .map_or_else(|| "0000-00-00".to_string(), format_utc_date);
        entries.push(Entry { name, bytes, modified });
    }
    entries.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    entries.truncate(MAX_ENTRIES);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{Level, Rule};
    use crate::scan;
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::{Duration, UNIX_EPOCH};

    fn temp_home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sapujagat-listing-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn scan_dir(home: &Path, rel: &str) -> Item {
        let rule = Rule {
            id: "uji-listing".into(),
            category: "Paket".into(),
            name: "Cache Uji".into(),
            path: rel.into(),
            level: Level::Aman,
            note: String::new(),
            busy: None,
        };
        scan::scan_rule(home, rule).expect("folder uji harus ditemukan")
    }

    fn write_with_mtime(path: &Path, size: usize, secs_since_epoch: u64) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut f = fs::File::create(path).unwrap();
        f.write_all(&vec![b'x'; size]).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(secs_since_epoch))
            .unwrap();
    }

    fn is_yyyy_mm_dd(s: &str) -> bool {
        let b = s.as_bytes();
        b.len() == 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b.iter()
                .enumerate()
                .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    }

    #[test]
    fn build_lists_at_most_20_largest_first_with_utc_dates_and_basename_only() {
        let home = temp_home("top20");
        let rel = "Library/Caches/Top20";
        let root = home.join(rel);

        for i in 1usize..=24 {
            let secs = match i {
                // 2024-02-29 23:59:59 UTC (hari kabisat, di UTC+7 sudah 2024-03-01)
                24 => 1_709_251_199,
                // 2024-03-01 00:00:00 UTC
                23 => 1_709_251_200,
                // 1970-01-01 00:00:00 UTC
                22 => 0,
                _ => 1_700_000_000,
            };
            write_with_mtime(&root.join(format!("file-{i:02}.bin")), i * 16_384, secs);
        }
        write_with_mtime(&root.join("dir-25/nested.bin"), 25 * 16_384, 1_700_000_000);

        let item = scan_dir(&home, rel);
        let entries = build(&home, &item);

        assert_eq!(entries.len(), 20, "daftar maksimal 20 entri");
        for w in entries.windows(2) {
            assert!(
                w[0].bytes >= w[1].bytes,
                "harus urut terbesar dulu: {} ({}) < {} ({})",
                w[0].name,
                w[0].bytes,
                w[1].name,
                w[1].bytes
            );
        }
        assert_eq!(entries[0].name, "dir-25");
        assert!(entries[0].bytes >= 25 * 16_384);
        assert_eq!(entries[1].name, "file-24.bin");
        assert_eq!(entries[1].modified, "2024-02-29");
        assert_eq!(entries[2].name, "file-23.bin");
        assert_eq!(entries[2].modified, "2024-03-01");
        assert_eq!(entries[3].name, "file-22.bin");
        assert_eq!(entries[3].modified, "1970-01-01");
        assert_eq!(entries[19].name, "file-06.bin");

        for e in &entries {
            assert!(
                !e.name.contains('/') && !e.name.contains('\\'),
                "nama hanya boleh nama file entri: {}",
                e.name
            );
            assert!(
                is_yyyy_mm_dd(&e.modified),
                "tanggal harus YYYY-MM-DD, dapat: {}",
                e.modified
            );
        }
        for dropped in 1..=5 {
            let name = format!("file-{dropped:02}.bin");
            assert!(
                !entries.iter().any(|e| e.name == name),
                "{name} tidak boleh masuk top 20"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn build_skips_symlinks_and_never_follows_nested_symlinks() {
        let home = temp_home("symlinks");
        let outside = home.join("luar");
        write_with_mtime(&outside.join("raksasa.bin"), 512 * 1024, 1_700_000_000);

        let rel = "Library/Caches/Symlinks";
        let root = home.join(rel);
        write_with_mtime(&root.join("folder-normal/kecil.bin"), 16_384, 1_700_000_000);
        std::os::unix::fs::symlink(outside.join("raksasa.bin"), root.join("folder-normal/tautan-dalam")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("tautan-dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("raksasa.bin"), root.join("tautan-file")).unwrap();

        let item = scan_dir(&home, rel);
        let entries = build(&home, &item);

        assert_eq!(entries.len(), 1, "symlink top-level harus dilewati: {entries:?}");
        assert_eq!(entries[0].name, "folder-normal");
        assert!(
            entries[0].bytes < 200 * 1024,
            "symlink di dalam folder tidak boleh diikuti saat menghitung ukuran: {}",
            entries[0].bytes
        );
    }

    #[test]
    fn build_redacts_sensitive_names_case_insensitively() {
        let batches: [(&str, &[&str], &[&str]); 2] = [
            (
                "ext",
                &[
                    "a.jks",
                    "B.KEYSTORE",
                    "c.p12",
                    "D.PFX",
                    "e.p8",
                    "F.PEM",
                    "g.key",
                    "H.CER",
                    "i.crt",
                    "J.MobileProvision",
                ],
                &["monkey.txt", "cache-data.bin"],
            ),
            (
                "names",
                &[
                    "my_Credential_1.json",
                    "APP_SECRET.txt",
                    "auth-Token.bin",
                    "dbPassword.cfg",
                    "gcp-Service-Account.json",
                    ".env",
                    ".ENV.production",
                    "id_rsa",
                    "ID_RSA.pub",
                    "id_ed25519",
                    "Id_Ed25519_work",
                    ".netrc",
                    ".NPMRC",
                    "Google-Services.JSON",
                ],
                &["env-info.txt", "archive.tar.gz"],
            ),
        ];

        for (tag, sensitive, benign) in batches {
            let home = temp_home(&format!("redact-{tag}"));
            let rel = format!("Library/Caches/Redact-{tag}");
            let root = home.join(&rel);
            for &name in sensitive.iter().chain(benign.iter()) {
                write_with_mtime(&root.join(name), 16_384, 1_700_000_000);
            }

            let item = scan_dir(&home, &rel);
            let entries = build(&home, &item);
            let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();

            assert_eq!(
                entries.len(),
                sensitive.len() + benign.len(),
                "batch {tag}: semua entri non-symlink harus hadir: {names:?}"
            );
            let hidden = names.iter().filter(|&&n| n == "[nama disembunyikan]").count();
            assert_eq!(
                hidden,
                sensitive.len(),
                "batch {tag}: harus ada {} entri disembunyikan, dapat {names:?}",
                sensitive.len()
            );
            for &s in sensitive {
                assert!(!names.contains(&s), "batch {tag}: '{s}' harus disembunyikan");
            }
            for &b in benign {
                assert!(
                    names.contains(&b),
                    "batch {tag}: '{b}' tidak boleh disembunyikan: {names:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn build_strips_control_chars_truncates_to_100_chars_and_never_opens_files() {
        use std::os::unix::fs::PermissionsExt;

        let home = temp_home("sanitize");
        let rel = "Library/Caches/Sanitize";
        let root = home.join(rel);

        let long_ascii = format!("{}.bin", "a".repeat(120));
        let long_utf8 = "é".repeat(115);
        let long_sensitive = format!("{}.pem", "b".repeat(120));

        write_with_mtime(&root.join("bad\nline\r\t\x1b\x07ok.bin"), 16_384, 1_700_000_000);
        write_with_mtime(&root.join(&long_ascii), 16_384, 1_700_000_000);
        write_with_mtime(&root.join(&long_utf8), 16_384, 1_700_000_000);
        write_with_mtime(&root.join(&long_sensitive), 16_384, 1_700_000_000);

        let secret_body = root.join("konten-rahasia-nama-biasa.bin");
        fs::write(&secret_body, "password=supersecret\n-----BEGIN PRIVATE KEY-----\n").unwrap();

        let locked = root.join("terkunci.bin");
        write_with_mtime(&locked, 16_384, 1_700_000_000);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let item = scan_dir(&home, rel);
        let entries = build(&home, &item);
        let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o600));

        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(entries.len(), 6, "semua 6 file harus terdaftar: {names:?}");
        for e in &entries {
            assert!(
                !e.name.chars().any(char::is_control),
                "karakter kontrol harus dibuang: {:?}",
                e.name
            );
            assert!(
                e.name.chars().count() <= 100,
                "nama harus dipotong maksimal 100 karakter: {} ({})",
                e.name,
                e.name.chars().count()
            );
        }
        assert!(names.contains(&"badlineok.bin"), "dapat: {names:?}");
        assert!(names.contains(&"a".repeat(100).as_str()), "dapat: {names:?}");
        assert!(names.contains(&"é".repeat(100).as_str()), "dapat: {names:?}");
        assert!(
            names.contains(&"[nama disembunyikan]"),
            "nama panjang berekstensi .pem tetap harus disembunyikan: {names:?}"
        );
        assert!(
            names.contains(&"konten-rahasia-nama-biasa.bin"),
            "isi file tidak boleh dibuka: {names:?}"
        );
        assert!(
            names.contains(&"terkunci.bin"),
            "file mode 0000 tetap harus terdaftar tanpa dibuka isinya: {names:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn jangan_and_symlinked_rule_folders_are_never_listed() {
        let home = temp_home("jangan");
        fs::create_dir_all(home.join("Downloads")).unwrap();
        fs::create_dir_all(home.join("Documents")).unwrap();
        fs::create_dir_all(home.join("proj")).unwrap();
        fs::write(home.join("Downloads/slip-gaji.pdf"), "x").unwrap();
        fs::write(home.join("Documents/surat.pdf"), "x").unwrap();
        std::os::unix::fs::symlink(home.join("Documents"), home.join("proj/cache")).unwrap();
        for (path, level) in [
            ("Downloads", Level::Jangan),
            ("proj/cache", Level::Cek),
            ("Downloads", Level::Manual),
        ] {
            let mut r = crate::rules::builtin().remove(0);
            (r.path, r.level) = (path.into(), level);
            let item = scan::scan_rule(&home, r).unwrap();
            assert_eq!(build(&home, &item), [], "{path} {level:?}");
        }
    }

    #[test]
    fn more_credential_names_are_hidden() {
        for name in [
            "id_ecdsa",
            "id_ecdsa.pub",
            "ID_DSA",
            ".pgpass",
            "server.PPK",
            "kubeconfig",
            "prod-kubeconfig.yaml",
        ] {
            assert!(is_sensitive(name), "{name}");
        }
        assert!(!is_sensitive("pgpass.log"));
    }
}
