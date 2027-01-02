const RUST_FILES: &[(&str, &str)] = &[
    ("src/ai.rs", include_str!("ai.rs")),
    ("src/app.rs", include_str!("app.rs")),
    ("src/clean.rs", include_str!("clean.rs")),
    ("src/config.rs", include_str!("config.rs")),
    ("src/disk.rs", include_str!("disk.rs")),
    ("src/guard.rs", include_str!("guard.rs")),
    ("src/listing.rs", include_str!("listing.rs")),
    ("src/main.rs", include_str!("main.rs")),
    ("src/preview.rs", include_str!("preview.rs")),
    ("src/rules.rs", include_str!("rules.rs")),
    ("src/scan.rs", include_str!("scan.rs")),
    ("src/select.rs", include_str!("select.rs")),
    ("src/tree.rs", include_str!("tree.rs")),
    ("src/ui.rs", include_str!("ui.rs")),
    ("src/update.rs", include_str!("update.rs")),
];

const OTHER_FILES: &[(&str, &str)] = &[
    ("config.example.toml", include_str!("../config.example.toml")),
    ("README.md", include_str!("../README.md")),
    ("docs/SAFETY.md", include_str!("../docs/SAFETY.md")),
];

const FORBIDDEN: &[&str] = &[
    "yang",
    "tidak",
    "dengan",
    "untuk",
    "dari",
    "sudah",
    "belum",
    "bisa",
    "akan",
    "dipindah",
    "dilewati",
    "berisi",
    "aman",
    "jangan",
    "cek",
    "dulu",
    "pilih",
    "batal",
    "bersihkan",
    "keluar",
    "pindai",
    "gulir",
    "tutup",
    "buka",
    "kategori",
    "temuan",
    "penjelasan",
    "pratinjau",
    "konfirmasi",
    "hasil",
    "memuat",
    "menghitung",
    "ukuran",
    "diubah",
    "jenis",
    "disembunyikan",
    "gagal",
    "ditemukan",
    "dipilih",
    "terpakai",
    "sisa",
    "tombol",
    "lihat",
    "geser",
    "nama",
    "isi",
    "daftar",
    "semua",
    "paket",
    "sistem",
    "kustom",
    "dan",
    "atau",
    "ini",
    "itu",
    "ada",
    "ke",
    "pakai",
    "jalankan",
    "lalu",
    "kamu",
    "hapus",
    "kirim",
    "siap",
    "memeriksa",
    "terpotong",
    "dipakai",
    "dibuat",
    "saat",
    "juga",
    "hanya",
    "masih",
    "lagi",
];

fn next_char(source: &str, i: usize) -> char {
    source[i..].chars().next().expect("valid utf-8 boundary")
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn match_raw_string_start(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
    if i > 0 && is_ident_continue(bytes[i - 1]) {
        return None;
    }
    let mut j = i;
    if matches!(bytes[j], b'b' | b'c') && bytes.get(j + 1) == Some(&b'r') {
        j += 2;
    } else if bytes[j] == b'r' {
        j += 1;
    } else {
        return None;
    }
    let hash_start = j;
    while bytes.get(j) == Some(&b'#') {
        j += 1;
    }
    (bytes.get(j) == Some(&b'"')).then_some((j + 1, j - hash_start))
}

fn has_hashes(bytes: &[u8], pos: usize, hashes: usize) -> bool {
    pos.checked_add(hashes)
        .and_then(|end| bytes.get(pos..end))
        .is_some_and(|slice| slice.iter().all(|&b| b == b'#'))
}

fn match_char_literal(source: &str, i: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut j = i + 1;
    let &first = bytes.get(j)?;
    if first == b'\\' {
        j += 1;
        let &esc = bytes.get(j)?;
        if esc == b'u' && bytes.get(j + 1) == Some(&b'{') {
            j += 2;
            while let Some(&b) = bytes.get(j) {
                if b == b'}' || b == b'\n' {
                    break;
                }
                j += 1;
            }
            if bytes.get(j) != Some(&b'}') {
                return None;
            }
            j += 1;
        } else if esc == b'x' {
            j += 1;
            let mut digits = 0;
            while digits < 2 && bytes.get(j).is_some_and(u8::is_ascii_hexdigit) {
                j += 1;
                digits += 1;
            }
        } else {
            let ch = next_char(source, j);
            if ch == '\n' {
                return None;
            }
            j += ch.len_utf8();
        }
    } else {
        let ch = next_char(source, j);
        if matches!(ch, '\'' | '\n' | '\r') {
            return None;
        }
        j += ch.len_utf8();
    }
    (bytes.get(j) == Some(&b'\'')).then_some(j + 1)
}

fn flush_word(path: &str, line: usize, word: &mut String, offenses: &mut Vec<String>) {
    if word.is_empty() {
        return;
    }
    let lower = word.to_lowercase();
    if FORBIDDEN.contains(&lower.as_str()) {
        offenses.push(format!("{path}:{line}:{word}"));
    }
    word.clear();
}

fn check_rust(path: &str, content: &str, offenses: &mut Vec<String>) {
    let source = content.split_once("mod tests {").map_or(content, |(head, _)| head);
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut line = 1usize;

    while i < len {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        if let Some((start, hashes)) = match_raw_string_start(bytes, i) {
            i = start;
            let mut word = String::new();
            let mut word_line = line;
            while i < len {
                if bytes[i] == b'"' && has_hashes(bytes, i + 1, hashes) {
                    flush_word(path, word_line, &mut word, offenses);
                    i += 1 + hashes;
                    break;
                }
                let ch = next_char(source, i);
                i += ch.len_utf8();
                if ch == '\n' {
                    flush_word(path, word_line, &mut word, offenses);
                    line += 1;
                } else if ch.is_alphanumeric() {
                    if word.is_empty() {
                        word_line = line;
                    }
                    word.push(ch);
                } else {
                    flush_word(path, word_line, &mut word, offenses);
                }
            }
            flush_word(path, word_line, &mut word, offenses);
            continue;
        }

        if bytes[i] == b'\'' {
            if let Some(next_i) = match_char_literal(source, i) {
                i = next_i;
            } else {
                i += 1;
            }
            continue;
        }

        if bytes[i] == b'"' {
            i += 1;
            let mut word = String::new();
            let mut word_line = line;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i >= len {
                        break;
                    }
                    if bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
                        while i < len && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
                            if bytes[i] == b'\n' {
                                line += 1;
                            }
                            i += 1;
                        }
                    } else if bytes[i] == b'u' && bytes.get(i + 1) == Some(&b'{') {
                        flush_word(path, word_line, &mut word, offenses);
                        i += 2;
                        while i < len && bytes[i] != b'}' {
                            if bytes[i] == b'\n' {
                                line += 1;
                            }
                            i += 1;
                        }
                        if i < len {
                            i += 1;
                        }
                    } else if bytes[i] == b'x' {
                        flush_word(path, word_line, &mut word, offenses);
                        i += 1;
                        let mut digits = 0;
                        while digits < 2 && bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
                            i += 1;
                            digits += 1;
                        }
                    } else {
                        flush_word(path, word_line, &mut word, offenses);
                        let ch = next_char(source, i);
                        i += ch.len_utf8();
                    }
                    continue;
                }
                if bytes[i] == b'"' {
                    flush_word(path, word_line, &mut word, offenses);
                    i += 1;
                    break;
                }
                let ch = next_char(source, i);
                i += ch.len_utf8();
                if ch == '\n' {
                    flush_word(path, word_line, &mut word, offenses);
                    line += 1;
                } else if ch.is_alphanumeric() {
                    if word.is_empty() {
                        word_line = line;
                    }
                    word.push(ch);
                } else {
                    flush_word(path, word_line, &mut word, offenses);
                }
            }
            flush_word(path, word_line, &mut word, offenses);
            continue;
        }

        if bytes[i] == b'\n' {
            line += 1;
        }
        i += 1;
    }
}

fn check_plain(path: &str, content: &str, offenses: &mut Vec<String>) {
    for (idx, text) in content.lines().enumerate() {
        let line = idx + 1;
        for word in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            let lower = word.to_lowercase();
            if FORBIDDEN.contains(&lower.as_str()) {
                offenses.push(format!("{path}:{line}:{word}"));
            }
        }
    }
}

#[test]
fn user_facing_text_is_english() {
    let mut offenses = Vec::new();
    for &(path, content) in RUST_FILES {
        check_rust(path, content, &mut offenses);
    }
    for &(path, content) in OTHER_FILES {
        check_plain(path, content, &mut offenses);
    }
    assert!(
        offenses.is_empty(),
        "Found {} Indonesian word(s):\n{}",
        offenses.len(),
        offenses.join("\n")
    );
}
