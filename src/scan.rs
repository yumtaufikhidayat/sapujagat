use crate::rules::Rule;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug)]
pub(crate) struct TargetInfo {
    pub bytes: u64,
    pub is_symlink: bool,
}

fn target_cache() -> &'static Mutex<HashMap<PathBuf, TargetInfo>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, TargetInfo>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_target_infos(infos: Vec<(PathBuf, TargetInfo)>) {
    let mut map = target_cache().lock().unwrap_or_else(|e| e.into_inner());
    for (path, info) in infos {
        map.insert(path, info);
    }
}

pub(crate) fn target_info(path: &Path) -> Option<TargetInfo> {
    target_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(path)
        .copied()
}

#[derive(Clone, Debug)]
pub struct Item {
    pub rule: Rule,
    /// Folder yang cocok dengan aturan.
    pub roots: Vec<PathBuf>,
    /// Isi folder tersebut. Inilah yang dipindahkan ke Trash, foldernya tetap ada.
    pub targets: Vec<PathBuf>,
    pub bytes: u64,
    pub unreadable: bool,
}

/// Ukuran yang benar-benar terpakai di disk. Symlink tidak diikuti.
pub(crate) fn disk_usage(path: &Path, unreadable: &mut bool) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&p) else {
            *unreadable = true;
            continue;
        };
        total += meta.blocks() * 512;
        if meta.is_dir() {
            match fs::read_dir(&p) {
                Ok(entries) => stack.extend(entries.flatten().map(|e| e.path())),
                Err(_) => *unreadable = true,
            }
        }
    }
    total
}

fn resolve(home: &Path, pattern: &str) -> Vec<PathBuf> {
    let full = home.join(pattern);
    let Some(prefix) = full
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix('*'))
    else {
        return if full.is_dir() { vec![full] } else { Vec::new() };
    };
    let Some(Ok(entries)) = full.parent().map(fs::read_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect()
}

/// `None` kalau foldernya tidak ada atau kosong.
pub fn scan_rule(home: &Path, rule: Rule) -> Option<Item> {
    let roots = resolve(home, &rule.path);
    let mut unreadable = false;
    let mut targets = Vec::new();
    for root in &roots {
        match fs::read_dir(root) {
            Ok(entries) => targets.extend(entries.flatten().map(|e| e.path())),
            Err(_) => unreadable = true,
        }
    }
    targets.sort();
    let mut bytes = 0u64;
    let mut infos = Vec::with_capacity(targets.len());
    for t in &targets {
        let is_symlink = fs::symlink_metadata(t)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        let sz = disk_usage(t, &mut unreadable);
        bytes += sz;
        infos.push((t.clone(), TargetInfo { bytes: sz, is_symlink }));
    }
    if targets.is_empty() && !unreadable {
        return None;
    }
    record_target_infos(infos);
    Some(Item {
        rule,
        roots,
        targets,
        bytes,
        unreadable,
    })
}

pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules;

    #[test]
    fn finds_wildcard_folders_and_skips_missing() {
        let h = std::env::temp_dir().join(format!("sapujagat-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&h);
        let caches = if cfg!(target_os = "macos") {
            "Library/Caches"
        } else {
            ".cache"
        };
        let dir = h.join(caches).join("Google/AndroidStudio2026.2/index");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a"), vec![1u8; 10_000]).unwrap();
        let find = |id: &str| rules::builtin().into_iter().find(|r| r.id == id).unwrap();
        let item = scan_rule(&h, find("studio-cache")).unwrap();
        assert_eq!(item.targets.len(), 1);
        assert!(item.bytes >= 10_000);
        assert!(scan_rule(&h, find("avd")).is_none());
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(1536), "1.5 KB");
    }
}
