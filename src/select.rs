//! Logika pemilihan bertingkat untuk temuan, root, folder, hingga berkas.

use crate::rules::Level;
use crate::scan::{self, Item};
use crate::tree::{ChildEntry, EntryKind, NodeKey, TreeRow, TreeRowKind, TreeState};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckMark {
    Uncheckable,
    Unchecked,
    Partial,
    Checked,
}

impl CheckMark {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckMark::Uncheckable => " - ",
            CheckMark::Unchecked => "[ ]",
            CheckMark::Partial => "[-]",
            CheckMark::Checked => "[x]",
        }
    }

    pub fn is_checkable(self) -> bool {
        !matches!(self, CheckMark::Uncheckable)
    }
}

pub fn is_keystore(path: &Path) -> bool {
    path.file_name().is_some_and(|n| {
        let lower = n.to_string_lossy().to_ascii_lowercase();
        lower.ends_with(".jks") || lower.ends_with(".keystore")
    })
}

pub fn is_entry_checkable(level: Level, kind: EntryKind, path: &Path) -> bool {
    level.removable() && kind != EntryKind::Symlink && !is_keystore(path)
}

pub fn is_multi_root_node(item: &Item, row: &TreeRow) -> bool {
    item.roots.len() > 1
        && row.depth == 1
        && matches!(&row.kind, TreeRowKind::Child { path, .. } if item.roots.contains(path))
}

#[derive(Default)]
pub struct Selection {
    /// Pemilihan parsial per id aturan: himpunan path maksimal saling lepas beserta ukurannya.
    partials: HashMap<String, BTreeMap<PathBuf, u64>>,
}

impl Selection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.partials.clear();
    }

    pub fn has_any(&self, items: &[Item], whole: &BTreeSet<String>) -> bool {
        items
            .iter()
            .any(|i| whole.contains(&i.rule.id) || self.partials.get(&i.rule.id).is_some_and(|m| !m.is_empty()))
    }

    pub fn selected_bytes(&self, items: &[Item], whole: &BTreeSet<String>) -> u64 {
        items
            .iter()
            .map(|item| {
                if whole.contains(&item.rule.id) {
                    item.bytes
                } else if let Some(map) = self.partials.get(&item.rule.id) {
                    map.values().copied().sum()
                } else {
                    0
                }
            })
            .sum()
    }

    pub fn chosen(&self, items: &[Item], whole: &BTreeSet<String>) -> Vec<Item> {
        let mut out = Vec::new();
        for item in items {
            if whole.contains(&item.rule.id) {
                out.push(item.clone());
            } else if let Some(map) = self.partials.get(&item.rule.id) {
                if !map.is_empty() {
                    let mut cloned = item.clone();
                    cloned.targets = map.keys().cloned().collect();
                    cloned.bytes = map.values().copied().sum();
                    out.push(cloned);
                }
            }
        }
        out
    }

    pub fn all_safe_whole(visible: &[&Item], whole: &BTreeSet<String>) -> bool {
        let mut has_safe = false;
        for item in visible {
            if item.rule.level == Level::Aman {
                has_safe = true;
                if !whole.contains(&item.rule.id) {
                    return false;
                }
            }
        }
        has_safe
    }

    pub fn toggle_safe(&mut self, visible: &[&Item], whole: &mut BTreeSet<String>) {
        let safe: Vec<String> = visible
            .iter()
            .filter(|i| i.rule.level == Level::Aman)
            .map(|i| i.rule.id.clone())
            .collect();
        if !safe.is_empty() && safe.iter().all(|id| whole.contains(id)) {
            for id in &safe {
                whole.remove(id);
                self.partials.remove(id);
            }
        } else {
            for id in safe {
                self.partials.remove(&id);
                whole.insert(id);
            }
        }
    }

    pub fn row_mark(&self, whole: &BTreeSet<String>, item: &Item, row: &TreeRow, tree: &TreeState) -> CheckMark {
        match &row.kind {
            TreeRowKind::Status(_) => CheckMark::Uncheckable,
            TreeRowKind::Finding { .. } => self.finding_mark(whole, item, tree),
            TreeRowKind::Child { path, entry_kind, .. } => {
                if is_multi_root_node(item, row) {
                    self.root_mark(whole, item, path, tree)
                } else {
                    self.entry_mark(whole, item, path, *entry_kind)
                }
            }
        }
    }

    fn finding_mark(&self, whole: &BTreeSet<String>, item: &Item, tree: &TreeState) -> CheckMark {
        if !item.rule.level.removable() {
            return CheckMark::Uncheckable;
        }
        if whole.contains(&item.rule.id) {
            return CheckMark::Checked;
        }
        let Some(map) = self.partials.get(&item.rule.id) else {
            return CheckMark::Unchecked;
        };
        if map.is_empty() {
            return CheckMark::Unchecked;
        }
        let checkable = checkable_top_targets(item, tree);
        if !checkable.is_empty() && checkable.iter().all(|(p, _)| map.contains_key(p)) {
            CheckMark::Checked
        } else {
            CheckMark::Partial
        }
    }

    fn root_mark(&self, whole: &BTreeSet<String>, item: &Item, root: &Path, tree: &TreeState) -> CheckMark {
        if !item.rule.level.removable() {
            return CheckMark::Uncheckable;
        }
        if whole.contains(&item.rule.id) {
            return CheckMark::Checked;
        }
        let Some(map) = self.partials.get(&item.rule.id) else {
            return CheckMark::Unchecked;
        };
        let has_under_root = map.keys().any(|p| p.starts_with(root) && p != root);
        if !has_under_root {
            return CheckMark::Unchecked;
        }
        let checkable = checkable_targets_under_root(item, root, tree);
        if !checkable.is_empty() && checkable.iter().all(|(p, _)| map.contains_key(p)) {
            CheckMark::Checked
        } else {
            CheckMark::Partial
        }
    }

    fn entry_mark(&self, whole: &BTreeSet<String>, item: &Item, path: &Path, kind: EntryKind) -> CheckMark {
        if !is_entry_checkable(item.rule.level, kind, path) {
            return CheckMark::Uncheckable;
        }
        if whole.contains(&item.rule.id) {
            return CheckMark::Checked;
        }
        let Some(map) = self.partials.get(&item.rule.id) else {
            return CheckMark::Unchecked;
        };
        if map.keys().any(|sel| path.starts_with(sel)) {
            CheckMark::Checked
        } else if kind == EntryKind::Dir && map.keys().any(|sel| sel.starts_with(path)) {
            CheckMark::Partial
        } else {
            CheckMark::Unchecked
        }
    }

    pub fn toggle_row(&mut self, whole: &mut BTreeSet<String>, item: &Item, row: &TreeRow, tree: &TreeState) {
        let mark = self.row_mark(whole, item, row, tree);
        if !mark.is_checkable() {
            return;
        }
        match &row.kind {
            TreeRowKind::Status(_) => {}
            TreeRowKind::Finding { .. } => self.toggle_finding(whole, item, mark),
            TreeRowKind::Child { path, bytes, .. } => {
                if is_multi_root_node(item, row) {
                    self.toggle_root(whole, item, path, mark, tree);
                } else {
                    self.toggle_entry(whole, item, path, *bytes, mark, tree);
                }
            }
        }
    }

    fn toggle_finding(&mut self, whole: &mut BTreeSet<String>, item: &Item, mark: CheckMark) {
        let id = &item.rule.id;
        match mark {
            CheckMark::Checked => {
                whole.remove(id);
                self.partials.remove(id);
            }
            CheckMark::Unchecked | CheckMark::Partial => {
                self.partials.remove(id);
                whole.insert(id.clone());
            }
            CheckMark::Uncheckable => {}
        }
    }

    fn toggle_root(
        &mut self,
        whole: &mut BTreeSet<String>,
        item: &Item,
        root: &Path,
        mark: CheckMark,
        tree: &TreeState,
    ) {
        let id = &item.rule.id;
        match mark {
            CheckMark::Checked => {
                if whole.remove(id) {
                    let mut map = BTreeMap::new();
                    for other_root in &item.roots {
                        if other_root != root {
                            for (p, sz) in checkable_targets_under_root(item, other_root, tree) {
                                map.insert(p, sz);
                            }
                        }
                    }
                    if map.is_empty() {
                        self.partials.remove(id);
                    } else {
                        self.partials.insert(id.clone(), map);
                    }
                } else if let Some(map) = self.partials.get_mut(id) {
                    map.retain(|p, _| !p.starts_with(root));
                    if map.is_empty() {
                        self.partials.remove(id);
                    }
                }
            }
            CheckMark::Unchecked | CheckMark::Partial => {
                let entries = checkable_targets_under_root(item, root, tree);
                if entries.is_empty() {
                    return;
                }
                let map = self.partials.entry(id.clone()).or_default();
                map.retain(|p, _| !p.starts_with(root));
                for (p, sz) in entries {
                    map.insert(p, sz);
                }
            }
            CheckMark::Uncheckable => {}
        }
    }

    fn toggle_entry(
        &mut self,
        whole: &mut BTreeSet<String>,
        item: &Item,
        path: &Path,
        bytes: u64,
        mark: CheckMark,
        tree: &TreeState,
    ) {
        let id = &item.rule.id;
        match mark {
            CheckMark::Unchecked | CheckMark::Partial => {
                let map = self.partials.entry(id.clone()).or_default();
                // Hapus semua turunan path ini agar himpunan tetap saling lepas tanpa hitung ganda.
                map.retain(|p, _| !p.starts_with(path));
                map.insert(path.to_path_buf(), bytes);
            }
            CheckMark::Checked => {
                if whole.remove(id) {
                    let map = split_whole_excluding(item, path, tree);
                    if map.is_empty() {
                        self.partials.remove(id);
                    } else {
                        self.partials.insert(id.clone(), map);
                    }
                } else if let Some(map) = self.partials.get_mut(id) {
                    if map.remove(path).is_none() {
                        let ancestor = map.keys().find(|sel| path.starts_with(sel)).cloned();
                        if let Some(anc) = ancestor {
                            map.remove(&anc);
                            split_dir_excluding(item, &anc, path, tree, map);
                        }
                    }
                    if map.is_empty() {
                        self.partials.remove(id);
                    }
                }
            }
            CheckMark::Uncheckable => {}
        }
    }
}

fn checkable_from_children(level: Level, children: &[ChildEntry]) -> Vec<(PathBuf, u64)> {
    children
        .iter()
        .filter(|c| is_entry_checkable(level, c.kind, &c.path))
        .map(|c| (c.path.clone(), c.bytes))
        .collect()
}

fn checkable_target_entry(item: &Item, target: &Path) -> Option<(PathBuf, u64)> {
    if !item.rule.level.removable() || is_keystore(target) {
        return None;
    }
    if let Some(info) = scan::target_info(target) {
        if info.is_symlink {
            return None;
        }
        return Some((target.to_path_buf(), info.bytes));
    }
    let fallback = if item.targets.len() == 1 { item.bytes } else { 0 };
    Some((target.to_path_buf(), fallback))
}

fn checkable_targets_under_root(item: &Item, root: &Path, tree: &TreeState) -> Vec<(PathBuf, u64)> {
    let key = NodeKey::Dir {
        rule_id: item.rule.id.clone(),
        path: root.to_path_buf(),
    };
    if let Some(children) = tree.loaded_children(&key) {
        return checkable_from_children(item.rule.level, children);
    }
    item.targets
        .iter()
        .filter(|t| t.parent() == Some(root))
        .filter_map(|t| checkable_target_entry(item, t))
        .collect()
}

fn checkable_top_targets(item: &Item, tree: &TreeState) -> Vec<(PathBuf, u64)> {
    if item.roots.len() > 1 {
        let mut out = Vec::new();
        for root in &item.roots {
            out.extend(checkable_targets_under_root(item, root, tree));
        }
        return out;
    }
    let key = NodeKey::Finding(item.rule.id.clone());
    if let Some(children) = tree.loaded_children(&key) {
        return checkable_from_children(item.rule.level, children);
    }
    item.targets
        .iter()
        .filter_map(|t| checkable_target_entry(item, t))
        .collect()
}

fn split_whole_excluding(item: &Item, excluded: &Path, tree: &TreeState) -> BTreeMap<PathBuf, u64> {
    let mut map = BTreeMap::new();
    if item.roots.len() > 1 {
        let containing_root = item
            .roots
            .iter()
            .find(|r| excluded.starts_with(r) && excluded != r.as_path());
        for root in &item.roots {
            if Some(root) != containing_root {
                for (p, sz) in checkable_targets_under_root(item, root, tree) {
                    map.insert(p, sz);
                }
            }
        }
        if let Some(root) = containing_root {
            let siblings = checkable_targets_under_root(item, root, tree);
            let mut top_anc = None;
            for (p, sz) in siblings {
                if excluded.starts_with(&p) {
                    top_anc = Some(p);
                } else {
                    map.insert(p, sz);
                }
            }
            if let Some(anc) = top_anc {
                if excluded != anc {
                    split_dir_excluding(item, &anc, excluded, tree, &mut map);
                }
            }
        }
    } else {
        let siblings = checkable_top_targets(item, tree);
        let mut top_anc = None;
        for (p, sz) in siblings {
            if excluded.starts_with(&p) {
                top_anc = Some(p);
            } else {
                map.insert(p, sz);
            }
        }
        if let Some(anc) = top_anc {
            if excluded != anc {
                split_dir_excluding(item, &anc, excluded, tree, &mut map);
            }
        }
    }
    map
}

fn split_dir_excluding(
    item: &Item,
    ancestor: &Path,
    excluded: &Path,
    tree: &TreeState,
    out: &mut BTreeMap<PathBuf, u64>,
) {
    let Ok(rel) = excluded.strip_prefix(ancestor) else {
        return;
    };
    let mut cur = ancestor.to_path_buf();
    for comp in rel.components() {
        let next = cur.join(comp);
        let key = NodeKey::Dir {
            rule_id: item.rule.id.clone(),
            path: cur,
        };
        if let Some(children) = tree.loaded_children(&key) {
            for child in children {
                if child.path == next {
                    continue;
                }
                if is_entry_checkable(item.rule.level, child.kind, &child.path) {
                    out.insert(child.path.clone(), child.bytes);
                }
            }
        }
        cur = next;
    }
}
