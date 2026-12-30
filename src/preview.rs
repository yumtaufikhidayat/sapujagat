//! Pratinjau file baca-saja. Isinya hanya untuk layar, tidak pernah dikirim ke chat.

use crate::listing;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

/// Batas baca pratinjau.
pub const LIMIT: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Text { lines: Vec<String>, truncated: bool },
    Binary,
    Hidden(&'static str),
    Refused(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub bytes: u64,
    pub modified: String,
    pub body: Body,
}

/// Tanpa ini, membuka FIFO yang ditukar di tengah jalan akan menggantung.
#[cfg(target_os = "macos")]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(not(target_os = "macos"))]
const O_NONBLOCK: i32 = 0o4000;

/// Hanya membaca. Dipanggil dari thread latar belakang.
pub fn load(home: &Path, path: &Path) -> Preview {
    let refused = |why| Preview {
        bytes: 0,
        modified: String::new(),
        body: Body::Refused(why),
    };
    let Ok(rel) = path.strip_prefix(home) else {
        return refused("outside home directory");
    };
    let Ok(meta) = path.symlink_metadata() else {
        return refused("cannot be read");
    };
    if meta.file_type().is_symlink() {
        return refused("symlinks are not followed");
    }
    if !meta.is_file() {
        return refused("not a regular file");
    }
    // Folder induk tidak boleh lewat symlink.
    let real_parent = path.parent().and_then(|p| p.canonicalize().ok());
    let expected = home.canonicalize().ok().zip(rel.parent()).map(|(h, r)| h.join(r));
    if real_parent.is_none() || real_parent != expected {
        return refused("passes through a symlink");
    }
    let info = |body| Preview {
        bytes: meta.len(),
        modified: meta.modified().map_or_else(|_| String::new(), listing::format_utc_date),
        body,
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if listing::is_sensitive(&name) {
        return info(Body::Hidden("keystore or credential"));
    }
    let Ok(file) = open(path, &meta) else {
        return info(Body::Refused("cannot be read"));
    };
    let mut data = Vec::new();
    if file.take(LIMIT as u64 + 1).read_to_end(&mut data).is_err() {
        return info(Body::Refused("cannot be read"));
    }
    let truncated = data.len() > LIMIT;
    data.truncate(LIMIT);
    if data.contains(&0) {
        return info(Body::Binary);
    }
    let text = match std::str::from_utf8(&data) {
        Ok(text) => text,
        // Karakter yang terpotong tepat di batas baca bukan tanda file biner.
        Err(e) if truncated && e.error_len().is_none() => {
            std::str::from_utf8(&data[..e.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => return info(Body::Binary),
    };
    if text.contains("PRIVATE KEY-----") {
        return info(Body::Hidden("contains a private key"));
    }
    info(Body::Text {
        lines: text.lines().map(clean_line).collect(),
        truncated,
    })
}

/// Membuka file yang sama persis dengan yang sudah diperiksa (menutup celah tukar symlink).
fn open(path: &Path, checked: &std::fs::Metadata) -> std::io::Result<File> {
    let file = OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.dev() != checked.dev() || meta.ino() != checked.ino() {
        return Err(std::io::Error::other("file changed"));
    }
    Ok(file)
}

/// Membuang karakter kontrol (termasuk ESC) dan pengubah arah teks.
fn clean_line(line: &str) -> String {
    line.replace('\t', "    ")
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sapujagat-preview-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("cache/app")).unwrap();
        dir.canonicalize().unwrap()
    }

    fn put(home: &Path, rel: &str, data: &[u8]) -> PathBuf {
        let path = home.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }

    fn lines(p: &Preview) -> (&[String], bool) {
        match &p.body {
            Body::Text { lines, truncated } => (lines, *truncated),
            other => panic!("harus teks, dapat {other:?}"),
        }
    }

    #[test]
    fn text_shows_lines_size_and_date() {
        let h = home("text");
        let p = load(&h, &put(&h, "cache/app/a.log", b"satu\n  dua\ttiga\r\n"));
        assert_eq!(
            lines(&p),
            (&["satu".to_string(), "  dua    tiga".to_string()][..], false)
        );
        assert_eq!(p.bytes, 17);
        assert_eq!(p.modified.len(), 10);
    }

    #[test]
    fn long_text_is_cut_at_limit_and_flagged() {
        let h = home("long");
        // Karakter multibyte melintasi batas tidak boleh membuat teks dianggap biner.
        let mut data = vec![b'a'; LIMIT - 1];
        data.extend_from_slice("é".repeat(100).as_bytes());
        let p = load(&h, &put(&h, "cache/app/big.txt", &data));
        let (l, truncated) = lines(&p);
        assert!(truncated);
        assert!(l.iter().map(String::len).sum::<usize>() <= LIMIT);
        let exact = load(&h, &put(&h, "cache/app/exact.txt", &vec![b'a'; LIMIT]));
        assert!(!lines(&exact).1);
    }

    #[test]
    fn binary_is_not_dumped() {
        let h = home("bin");
        assert_eq!(load(&h, &put(&h, "cache/app/a.bin", b"ab\0cd")).body, Body::Binary);
        assert_eq!(
            load(&h, &put(&h, "cache/app/b.bin", &[0xff, 0xfe, 0x41, 0x80])).body,
            Body::Binary
        );
    }

    #[test]
    fn control_and_escape_characters_are_removed() {
        let h = home("ctrl");
        let p = load(
            &h,
            &put(&h, "cache/app/e.txt", "a\x1b[31mb\x07\x08\u{9b}\u{202e}c\n".as_bytes()),
        );
        assert_eq!(lines(&p).0, ["a[31mbc"]);
    }

    #[test]
    fn credentials_and_keystores_are_never_shown() {
        let h = home("secret");
        for name in [
            "release.jks",
            "a.keystore",
            ".env",
            ".env.local",
            "id_rsa",
            "key.pem",
            "credentials.json",
            ".netrc",
        ] {
            let p = load(&h, &put(&h, &format!("cache/app/{name}"), b"rahasia=123"));
            assert!(matches!(p.body, Body::Hidden(_)), "{name}: {:?}", p.body);
        }
        // Nama biasa, isinya kunci privat.
        let pem = b"-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n";
        let p = load(&h, &put(&h, "cache/app/notes.txt", pem));
        assert!(matches!(p.body, Body::Hidden(_)), "{:?}", p.body);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_fifos_folders_and_outside_home_are_refused() {
        let h = home("refuse");
        let target = put(&h, "cache/app/real.txt", b"isi");
        std::os::unix::fs::symlink(&target, h.join("cache/app/link")).unwrap();
        std::os::unix::fs::symlink(h.join("cache/app"), h.join("cache/dirlink")).unwrap();
        let fifo = h.join("cache/app/pipa");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        for path in [
            h.join("cache/app/link"),
            h.join("cache/dirlink/real.txt"),
            fifo,
            h.join("cache/app"),
            h.join("cache/app/tidak-ada"),
            PathBuf::from("/etc/hosts"),
        ] {
            let p = load(&h, &path);
            assert!(matches!(p.body, Body::Refused(_)), "{}: {:?}", path.display(), p.body);
        }
    }
}
