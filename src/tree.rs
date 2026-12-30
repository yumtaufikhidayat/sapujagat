//! Pohon baca-saja untuk daftar temuan dan layar konfirmasi.

use crate::clean::{PlanItem, Planned};
use crate::rules::Level;
use crate::scan::{self, Item};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NodeKey {
    Finding(String),
    Dir { rule_id: String, path: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowId {
    Finding(String),
    Entry { rule_id: String, path: PathBuf },
    Status { parent: NodeKey },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    File,
    Symlink,
}

#[derive(Clone, Debug)]
pub struct ChildEntry {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub unreadable: bool,
    pub kind: EntryKind,
}

#[derive(Clone, Debug)]
pub enum LoadState {
    Loading,
    Ready(Vec<ChildEntry>),
    Unreadable,
}

#[derive(Clone, Debug)]
pub enum TreeRowKind {
    Finding {
        open: bool,
    },
    Child {
        path: PathBuf,
        name: String,
        bytes: u64,
        unreadable: bool,
        entry_kind: EntryKind,
        open: bool,
    },
    Status(&'static str),
}

#[derive(Clone, Debug)]
pub struct TreeRow {
    pub id: RowId,
    pub item_idx: usize,
    pub depth: usize,
    pub kind: TreeRowKind,
}

impl TreeRow {
    /// File biasa yang bisa dipratinjau.
    pub fn file_path(&self) -> Option<&Path> {
        match &self.kind {
            TreeRowKind::Child {
                path,
                entry_kind: EntryKind::File,
                ..
            } => Some(path),
            _ => None,
        }
    }

    pub fn expandable_key(&self, item: &Item) -> Option<(NodeKey, bool)> {
        match &self.kind {
            TreeRowKind::Finding { open } => Some((NodeKey::Finding(item.rule.id.clone()), *open)),
            TreeRowKind::Child {
                path,
                entry_kind: EntryKind::Dir,
                open,
                ..
            } => Some((
                NodeKey::Dir {
                    rule_id: item.rule.id.clone(),
                    path: path.clone(),
                },
                *open,
            )),
            _ => None,
        }
    }

    /// Kolom relatif terhadap sisi dalam kiri panel daftar untuk penanda `▸`/`▾`.
    pub fn marker_col(&self, item: &Item) -> Option<usize> {
        match &self.kind {
            TreeRowKind::Finding { .. } => {
                let size_w = scan::human(item.bytes).len().max(9);
                Some(4 + 9 + size_w + 2)
            }
            TreeRowKind::Child {
                bytes,
                entry_kind: EntryKind::Dir,
                ..
            } => {
                let size_w = scan::human(*bytes).len().max(9);
                Some(4 + 9 + size_w + 2 + 2 * self.depth)
            }
            _ => None,
        }
    }
}

pub struct TreeState {
    open: HashSet<NodeKey>,
    cache: HashMap<NodeKey, LoadState>,
    tx: Sender<(u64, NodeKey, LoadState)>,
    rx: Receiver<(u64, NodeKey, LoadState)>,
    generation: u64,
}

impl TreeState {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            open: HashSet::new(),
            cache: HashMap::new(),
            tx,
            rx,
            generation: 0,
        }
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.open.clear();
        self.cache.clear();
    }

    pub fn loaded_children(&self, key: &NodeKey) -> Option<&[ChildEntry]> {
        match self.cache.get(key) {
            Some(LoadState::Ready(children)) => Some(children.as_slice()),
            _ => None,
        }
    }

    /// Mengambil hasil pembacaan anak pohon dari thread latar belakang.
    /// Mengembalikan `true` jika ada perubahan cache.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((generation, key, state)) = self.rx.try_recv() {
            if generation == self.generation {
                self.cache.insert(key, state);
                changed = true;
            }
        }
        changed
    }

    pub fn toggle(&mut self, home: &Path, item: &Item, key: NodeKey) {
        if self.open.remove(&key) {
            return;
        }
        self.open.insert(key.clone());
        if self.cache.contains_key(&key) {
            return;
        }
        self.cache.insert(key.clone(), LoadState::Loading);

        let tx = self.tx.clone();
        let generation = self.generation;
        let home = home.to_path_buf();
        let send_key = key.clone();

        match key {
            NodeKey::Finding(_) if item.roots.len() > 1 => {
                let roots = item.roots.clone();
                let targets = item.targets.clone();
                thread::spawn(move || {
                    let _ = &home;
                    #[cfg(test)]
                    crate::app::notify_tree_load(&home);
                    let state = load_multi_roots(&roots, &targets);
                    let _ = tx.send((generation, send_key, state));
                });
            }
            NodeKey::Finding(_) => {
                let targets = item.targets.clone();
                let unreadable = item.unreadable;
                thread::spawn(move || {
                    let _ = &home;
                    #[cfg(test)]
                    crate::app::notify_tree_load(&home);
                    let state = load_targets(&targets, unreadable);
                    let _ = tx.send((generation, send_key, state));
                });
            }
            // Simpul root: hanya target hasil pindai, sama seperti yang akan dipindah.
            NodeKey::Dir { path, .. } if item.roots.len() > 1 && item.roots.contains(&path) => {
                let targets: Vec<PathBuf> = item
                    .targets
                    .iter()
                    .filter(|t| t.parent() == Some(path.as_path()))
                    .cloned()
                    .collect();
                let unreadable = item.unreadable;
                thread::spawn(move || {
                    let _ = &home;
                    #[cfg(test)]
                    crate::app::notify_tree_load(&home);
                    let state = load_targets(&targets, unreadable);
                    let _ = tx.send((generation, send_key, state));
                });
            }
            NodeKey::Dir { path, .. } => {
                thread::spawn(move || {
                    let _ = &home;
                    #[cfg(test)]
                    crate::app::notify_tree_load(&home);
                    let state = load_dir(&path);
                    let _ = tx.send((generation, send_key, state));
                });
            }
        }
    }

    pub fn rows(&self, visible: &[&Item]) -> Vec<TreeRow> {
        let mut out = Vec::with_capacity(visible.len());
        for (item_idx, item) in visible.iter().enumerate() {
            let key = NodeKey::Finding(item.rule.id.clone());
            let open = self.open.contains(&key);
            out.push(TreeRow {
                id: RowId::Finding(item.rule.id.clone()),
                item_idx,
                depth: 0,
                kind: TreeRowKind::Finding { open },
            });
            if open {
                self.push_children(&mut out, &item.rule.id, item_idx, &key, 1);
            }
        }
        out
    }

    fn push_children(&self, out: &mut Vec<TreeRow>, rule_id: &str, item_idx: usize, parent: &NodeKey, depth: usize) {
        match self.cache.get(parent) {
            None | Some(LoadState::Loading) => {
                out.push(TreeRow {
                    id: RowId::Status { parent: parent.clone() },
                    item_idx,
                    depth,
                    kind: TreeRowKind::Status("memindai..."),
                });
            }
            Some(LoadState::Unreadable) => {
                out.push(TreeRow {
                    id: RowId::Status { parent: parent.clone() },
                    item_idx,
                    depth,
                    kind: TreeRowKind::Status("tidak bisa dibaca"),
                });
            }
            Some(LoadState::Ready(children)) if children.is_empty() => {
                out.push(TreeRow {
                    id: RowId::Status { parent: parent.clone() },
                    item_idx,
                    depth,
                    kind: TreeRowKind::Status("kosong"),
                });
            }
            Some(LoadState::Ready(children)) => {
                for child in children {
                    let child_key = if child.kind == EntryKind::Dir {
                        Some(NodeKey::Dir {
                            rule_id: rule_id.to_string(),
                            path: child.path.clone(),
                        })
                    } else {
                        None
                    };
                    let open = child_key.as_ref().is_some_and(|k| self.open.contains(k));
                    out.push(TreeRow {
                        id: RowId::Entry {
                            rule_id: rule_id.to_string(),
                            path: child.path.clone(),
                        },
                        item_idx,
                        depth,
                        kind: TreeRowKind::Child {
                            path: child.path.clone(),
                            name: child.name.clone(),
                            bytes: child.bytes,
                            unreadable: child.unreadable,
                            entry_kind: child.kind,
                            open,
                        },
                    });
                    if open {
                        if let Some(key) = child_key {
                            self.push_children(out, rule_id, item_idx, &key, depth + 1);
                        }
                    }
                }
            }
        }
    }
}

pub fn tilde_path(home: &Path, path: &Path) -> String {
    path.strip_prefix(home)
        .map_or_else(|_| path.display().to_string(), |rel| format!("~/{}", rel.display()))
}

fn inspect_path(path: PathBuf) -> Option<ChildEntry> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let meta = fs::symlink_metadata(&path).ok()?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        Some(ChildEntry {
            path,
            name,
            bytes: meta.blocks() * 512,
            unreadable: false,
            kind: EntryKind::Symlink,
        })
    } else if ft.is_dir() {
        let mut unreadable = false;
        let bytes = scan::disk_usage(&path, &mut unreadable);
        Some(ChildEntry {
            path,
            name,
            bytes,
            unreadable,
            kind: EntryKind::Dir,
        })
    } else {
        Some(ChildEntry {
            path,
            name,
            bytes: meta.blocks() * 512,
            unreadable: false,
            kind: EntryKind::File,
        })
    }
}

fn sort_children(children: &mut [ChildEntry]) {
    children.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
}

fn load_targets(targets: &[PathBuf], unreadable: bool) -> LoadState {
    if targets.is_empty() {
        return if unreadable {
            LoadState::Unreadable
        } else {
            LoadState::Ready(Vec::new())
        };
    }
    let mut children: Vec<ChildEntry> = targets.iter().filter_map(|p| inspect_path(p.clone())).collect();
    sort_children(&mut children);
    LoadState::Ready(children)
}

fn load_multi_roots(roots: &[PathBuf], targets: &[PathBuf]) -> LoadState {
    let mut entries = Vec::with_capacity(roots.len());
    for root in roots {
        let mut unreadable = false;
        let matching: Vec<&PathBuf> = targets.iter().filter(|t| t.parent() == Some(root.as_path())).collect();
        let bytes = if matching.is_empty() {
            if fs::read_dir(root).is_err() {
                unreadable = true;
            }
            0
        } else {
            matching.iter().map(|t| scan::disk_usage(t, &mut unreadable)).sum()
        };
        let name = root
            .file_name()
            .map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
        entries.push(ChildEntry {
            path: root.clone(),
            name,
            bytes,
            unreadable,
            kind: EntryKind::Dir,
        });
    }
    sort_children(&mut entries);
    LoadState::Ready(entries)
}

fn load_dir(dir: &Path) -> LoadState {
    let Ok(rd) = fs::read_dir(dir) else {
        return LoadState::Unreadable;
    };
    let mut children: Vec<ChildEntry> = rd.flatten().filter_map(|e| inspect_path(e.path())).collect();
    sort_children(&mut children);
    LoadState::Ready(children)
}

pub struct ConfirmTarget {
    pub path: String,
    pub bytes: u64,
    pub skip: Option<&'static str>,
}

pub struct ConfirmRoot {
    pub path: String,
    pub bytes: u64,
    pub targets: Vec<ConfirmTarget>,
}

pub struct ConfirmRule {
    pub level: Level,
    pub name: String,
    pub bytes: u64,
    pub roots: Vec<ConfirmRoot>,
    pub targets: Vec<ConfirmTarget>,
}

pub fn confirm_rules(home: &Path, plan: &[PlanItem]) -> Vec<ConfirmRule> {
    plan.iter()
        .map(|PlanItem { item, targets: planned }| {
            let build_target = |target: &Planned| -> ConfirmTarget {
                let mut path = tilde_path(home, &target.path);
                if target.is_dir && !path.ends_with('/') {
                    path.push('/');
                }
                ConfirmTarget {
                    path,
                    bytes: target.bytes,
                    skip: target.skip,
                }
            };

            if item.roots.len() > 1 {
                let mut sorted_roots = item.roots.clone();
                sorted_roots.sort();
                let mut total_bytes = 0u64;
                let mut roots = Vec::with_capacity(sorted_roots.len());
                let mut assigned = vec![false; planned.len()];

                for root in &sorted_roots {
                    let mut root_bytes = 0u64;
                    let mut root_targets = Vec::new();
                    for (idx, target) in planned.iter().enumerate() {
                        if !assigned[idx] && target.path.starts_with(root) && &target.path != root {
                            assigned[idx] = true;
                            let ct = build_target(target);
                            if ct.skip.is_none() {
                                root_bytes += ct.bytes;
                            }
                            root_targets.push(ct);
                        }
                    }
                    if !root_targets.is_empty() {
                        total_bytes += root_bytes;
                        roots.push(ConfirmRoot {
                            path: format!("{}/", tilde_path(home, root)),
                            bytes: root_bytes,
                            targets: root_targets,
                        });
                    }
                }

                let mut extra_targets = Vec::new();
                for (idx, target) in planned.iter().enumerate() {
                    if !assigned[idx] {
                        let ct = build_target(target);
                        if ct.skip.is_none() {
                            total_bytes += ct.bytes;
                        }
                        extra_targets.push(ct);
                    }
                }

                ConfirmRule {
                    level: item.rule.level,
                    name: item.rule.name.clone(),
                    bytes: total_bytes,
                    roots,
                    targets: extra_targets,
                }
            } else {
                let mut total_bytes = 0u64;
                let targets = planned
                    .iter()
                    .map(|target| {
                        let ct = build_target(target);
                        if ct.skip.is_none() {
                            total_bytes += ct.bytes;
                        }
                        ct
                    })
                    .collect();
                ConfirmRule {
                    level: item.rule.level,
                    name: item.rule.name.clone(),
                    bytes: total_bytes,
                    roots: Vec::new(),
                    targets,
                }
            }
        })
        .collect()
}
