//! Pagar terakhir sebelum apa pun dipindahkan ke Trash.
//! Berlaku untuk aturan bawaan maupun aturan buatan pengguna.

use std::path::{Component, Path};

/// Folder ini, isinya, dan folder induknya tidak boleh dihapus.
const PROTECTED: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Movies",
    "Music",
    "Pictures",
    ".ssh",
    ".gnupg",
    ".aws",
    "Library/Keychains",
    "Library/Application Support",
    "Library/Preferences",
    "Library/Mobile Documents",
    "Library/CloudStorage",
    "Library/Developer/Xcode/Archives",
    "Library/Mail",
    "Library/Messages",
    "Library/Containers",
    "Library/Group Containers",
    "Library/Safari",
    "Library/Cookies",
    "Library/Calendars",
    // Linux: setelan, keyring, profil aplikasi, dan folder pribadi.
    ".config",
    ".local/share",
    ".mozilla",
    ".thunderbird",
    ".var",
    "Videos",
];

fn is_protected(rel: &Path) -> bool {
    // macOS umumnya tidak membedakan huruf besar kecil.
    let rel = rel.to_string_lossy().to_lowercase();
    let rel = Path::new(&rel);
    PROTECTED.iter().any(|p| {
        let p = p.to_lowercase();
        rel.starts_with(&p) || Path::new(&p).starts_with(rel)
    })
}

pub fn check(home: &Path, target: &Path) -> Result<(), &'static str> {
    if target
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err("path contains . or ..");
    }
    let rel = target.strip_prefix(home).map_err(|_| "outside home directory")?;
    if rel.components().count() < 2 {
        return Err("too close to home directory");
    }
    if is_protected(rel) {
        return Err("protected folder");
    }
    let ext = target.extension().and_then(|e| e.to_str()).unwrap_or("");
    if ext.eq_ignore_ascii_case("jks") || ext.eq_ignore_ascii_case("keystore") {
        return Err("keystores are never removed");
    }
    let meta = target.symlink_metadata().map_err(|_| "cannot be read")?;
    if meta.file_type().is_symlink() {
        return Err("symlink skipped");
    }
    // Folder induk tidak boleh lewat symlink ke tempat lain.
    let parent = target.parent().ok_or("no parent folder")?;
    let real_parent = parent.canonicalize().map_err(|_| "cannot be read")?;
    let real_home = home.canonicalize().map_err(|_| "home directory cannot be read")?;
    let rel_parent = rel.parent().ok_or("no parent folder")?;
    if real_parent != real_home.join(rel_parent) {
        return Err("passes through a symlink");
    }
    Ok(())
}

/// Memeriksa isi `target` tanpa mengikuti symlink.
/// Menolak keystore untuk semua aturan, repo git kalau `refuse_git` aktif,
/// dan folder yang tidak bisa dibaca karena isinya tidak bisa dipastikan aman.
pub fn check_contents(target: &Path, refuse_git: bool) -> Result<(), &'static str> {
    let mut stack = vec![target.to_path_buf()];
    while let Some(path) = stack.pop() {
        if let Some(name) = path.file_name() {
            let lower = name.to_string_lossy().to_ascii_lowercase();
            if lower.ends_with(".jks") || lower.ends_with(".keystore") {
                return Err("contains a keystore");
            }
            if refuse_git && lower == ".git" {
                return Err("contains a git repo");
            }
        }
        let meta = path.symlink_metadata().map_err(|_| "contents cannot be inspected")?;
        if meta.file_type().is_dir() {
            let entries = std::fs::read_dir(&path).map_err(|_| "contents cannot be inspected")?;
            for entry in entries {
                let entry = entry.map_err(|_| "contents cannot be inspected")?;
                stack.push(entry.path());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn home(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sapujagat-guard-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn make(home: &Path, rel: &str) -> std::path::PathBuf {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "x").unwrap();
        p
    }

    #[test]
    fn allows_cache_entry() {
        let h = home("ok");
        let p = make(&h, "Library/Developer/Xcode/DerivedData/App-abc");
        assert!(check(&h, &p).is_ok());
    }

    #[test]
    fn refuses_dangerous_paths() {
        let h = home("bad");
        for rel in [
            "Documents/skripsi.pdf",
            "documents/skripsi.pdf",
            ".ssh/id_ed25519",
            "Library/Developer/Xcode/Archives/a",
            "proyek/upload.jks",
            ".config/app/setting",
            ".local/share/keyrings/login",
            "catatan.txt",
        ] {
            let p = make(&h, rel);
            assert!(check(&h, &p).is_err(), "{rel} harus ditolak");
        }
        // Induk dari folder terlindungi juga ditolak.
        assert!(check(&h, &h.join("Library/Developer")).is_err());
        assert!(check(&h, Path::new("/etc/hosts")).is_err());
        assert!(check(&h, &h.join("a/../Documents/skripsi.pdf")).is_err());
    }

    #[test]
    fn detects_keystore_and_git_inside_folder() {
        let h = home("precious");
        make(&h, "proj/build/a/release.JKS");
        make(&h, "proj/src/.git/config");
        make(&h, "proj/out/app.apk");
        assert_eq!(check_contents(&h.join("proj/build"), false), Err("contains a keystore"));
        assert_eq!(check_contents(&h.join("proj/build"), true), Err("contains a keystore"));
        assert_eq!(check_contents(&h.join("proj/src"), true), Err("contains a git repo"));
        assert_eq!(check_contents(&h.join("proj/src"), false), Ok(()));
        assert_eq!(check_contents(&h.join("proj/out"), true), Ok(()));
        assert_eq!(check_contents(&h.join("proj/out"), false), Ok(()));
    }

    #[test]
    fn detects_keystore_alongside_git_for_builtin() {
        let h = home("builtin-git-keystore");
        make(&h, "mix/.git/config");
        make(&h, "mix/sub/release.jks");
        make(&h, "inside/.git/sub/debug.KEYSTORE");
        assert_eq!(check_contents(&h.join("mix"), false), Err("contains a keystore"));
        assert_eq!(check_contents(&h.join("inside"), false), Err("contains a keystore"));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_unreadable_subfolder_and_does_not_follow_symlinks() {
        use std::os::unix::fs::PermissionsExt;

        let h = home("unreadable-symlink");
        make(&h, "luar/secret.jks");
        fs::create_dir_all(h.join("cache/entri")).unwrap();
        std::os::unix::fs::symlink(h.join("luar"), h.join("cache/entri/tautan")).unwrap();
        assert_eq!(check_contents(&h.join("cache/entri"), false), Ok(()));
        assert_eq!(check_contents(&h.join("cache/entri"), true), Ok(()));

        assert_eq!(
            check_contents(&h.join("tidak-ada"), false),
            Err("contents cannot be inspected")
        );

        let locked = h.join("cache/terkunci/sub");
        fs::create_dir_all(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = fs::read_dir(&locked).is_err();
        let result = check_contents(&h.join("cache/terkunci"), false);
        let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o755));
        if unreadable {
            assert_eq!(result, Err("contents cannot be inspected"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks() {
        let h = home("link");
        make(&h, "Documents/penting/file");
        fs::create_dir_all(h.join(".gradle")).unwrap();
        std::os::unix::fs::symlink(h.join("Documents/penting"), h.join(".gradle/caches")).unwrap();
        assert!(check(&h, &h.join(".gradle/caches")).is_err());
        assert!(check(&h, &h.join(".gradle/caches/file")).is_err());
    }

    #[test]
    fn refuses_macos_personal_library_folders_and_allows_homebrew_cache() {
        let protected = [
            "Library/Mail",
            "Library/Messages",
            "Library/Containers",
            "Library/Group Containers",
            "Library/Safari",
            "Library/Cookies",
            "Library/Calendars",
        ];

        type Case = (&'static str, fn(&str) -> String);
        let cases: &[Case] = &[
            ("normal", |s| s.to_string()),
            ("lower", |s| s.to_lowercase()),
            ("upper", |s| s.to_uppercase()),
            ("mixed", |s| {
                s.chars()
                    .enumerate()
                    .map(|(i, c)| {
                        if i % 2 == 0 {
                            c.to_ascii_uppercase()
                        } else {
                            c.to_ascii_lowercase()
                        }
                    })
                    .collect()
            }),
        ];

        for (tag, transform) in cases {
            let h = home(&format!("macos-data-{tag}"));
            for dir in protected {
                let cased_dir = transform(dir);
                let direct = make(&h, &format!("{cased_dir}/x"));
                let nested = make(&h, &format!("{cased_dir}/sub/data.db"));
                let folder = h.join(&cased_dir);

                assert_eq!(
                    check(&h, &folder),
                    Err("protected folder"),
                    "folder {cased_dir} harus ditolak"
                );
                assert_eq!(
                    check(&h, &direct),
                    Err("protected folder"),
                    "isi {cased_dir}/x harus ditolak"
                );
                assert_eq!(
                    check(&h, &nested),
                    Err("protected folder"),
                    "isi {cased_dir}/sub/data.db harus ditolak"
                );
            }
        }

        let h = home("macos-data-allowed");
        let allowed = make(&h, "Library/Caches/Homebrew/x");
        assert!(
            check(&h, &allowed).is_ok(),
            "Library/Caches/Homebrew/x harus tetap diizinkan"
        );
    }
}
