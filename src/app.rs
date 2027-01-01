use crate::config::Config;
use crate::disk::{self, Disk};
#[cfg(test)]
use crate::rules::Level;
use crate::scan::human;
use crate::scan::{self, Item};
use crate::select::{CheckMark, Selection};
use crate::tree::{self, ConfirmRule, TreeRow, TreeState};
use crate::{ai, clean, listing, preview, update};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::thread;

pub const ALL: &str = "All";
pub const WIDE_CHAT_WIDTH: u16 = 100;
const NAME_STEP: isize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Categories,
    Findings,
}

/// Isi dialog hasil.
#[derive(Debug)]
pub struct ReportView {
    pub title: &'static str,
    pub lines: Vec<String>,
    pub scroll: Cell<usize>,
    pub max_scroll: Cell<usize>,
    pub page: Cell<usize>,
}

impl ReportView {
    pub fn new(title: &'static str, lines: Vec<String>) -> Self {
        ReportView {
            title,
            lines,
            scroll: Cell::new(0),
            max_scroll: Cell::new(0),
            page: Cell::new(10),
        }
    }

    /// Judul dan isi mengikuti kenyataan: berhasil hanya kalau semuanya pindah.
    pub fn from_outcome(outcome: &clean::Outcome) -> Self {
        const NOTE: &str = "Disk space is freed only after Trash is emptied.";
        let size = human(outcome.bytes);
        let count = outcome.moved;
        let noun = if count == 1 { "item" } else { "items" };
        let problems = &outcome.problems;
        let (title, mut lines, heading) = if outcome.dry_run {
            let mut first = format!("{count} {noun} would move to Trash ({size})");
            if let Some((_, why)) = problems.first() {
                first.push_str(&format!(", {} skipped ({why})", problems.len()));
            }
            let lines = vec![first, "Nothing was moved. This is only a simulation.".into()];
            ("Simulation (dry-run)", lines, "Would be skipped:")
        } else if count == 0 {
            let lines = vec!["No files were moved.".into()];
            ("Nothing was moved", lines, "Skipped or failed:")
        } else if problems.is_empty() {
            let lines = vec![format!("{count} {noun}, {size}"), NOTE.into()];
            ("Moved to Trash", lines, "")
        } else {
            let lines = vec![format!("{count} {noun}, {size} moved."), NOTE.into()];
            ("Partly moved to Trash", lines, "Skipped or failed:")
        };
        if !problems.is_empty() {
            lines.push(String::new());
            lines.push(heading.into());
            lines.extend(problems.iter().map(|(what, why)| format!("- {what}: {why}")));
        }
        Self::new(title, lines)
    }
}

/// Panel pratinjau di sisi kanan. Isinya hanya untuk layar, tidak pernah ikut ke chat.
pub struct PreviewPane {
    /// `None` kalau baris yang disorot bukan file.
    file: Option<PathBuf>,
    pub path: String,
    pub content: Option<preview::Preview>,
    loading: Option<Receiver<preview::Preview>>,
    pub scroll: Cell<usize>,
    pub max_scroll: Cell<usize>,
    pub page: Cell<usize>,
    focused: Cell<bool>,
}

pub enum Mode {
    List,
    Confirm {
        rules: Vec<ConfirmRule>,
        computing: Option<Receiver<(Vec<ConfirmRule>, Vec<clean::PlanItem>)>>,
        /// Persis yang tampil di layar; hanya ini yang boleh dijalankan.
        plan: Vec<clean::PlanItem>,
        scroll: Cell<usize>,
        max_scroll: Cell<Option<usize>>,
        page: Cell<usize>,
    },
    Report(ReportView),
    Ask {
        focused: Cell<bool>,
    },
}

pub type Pending = (String, String, Receiver<Result<String, String>>);

pub struct App {
    pub cfg: Config,
    pub home: PathBuf,
    pub items: Vec<Item>,
    pub disk: Option<Disk>,
    reading_disk: Option<Receiver<Option<Disk>>>,
    pub scanning: Option<Receiver<Item>>,
    pub category: usize,
    pub cursor: usize,
    pub focus: Focus,
    /// Id aturan yang dicentang utuh.
    pub selected: BTreeSet<String>,
    selection: Selection,
    pub dry_run: bool,
    pub mode: Mode,
    pub preview: Option<PreviewPane>,
    /// Geseran nama di panel temuan, dalam kolom.
    pub hscroll: Cell<usize>,
    pub quit: bool,
    pub update_available: Option<String>,
    checking_update: Option<Receiver<Option<String>>>,
    pub status: ai::Status,
    checking: Option<Receiver<ai::Status>>,
    pub chat: Vec<ai::Turn>,
    chat_listed: Vec<usize>,
    /// Pertanyaan yang sedang dijawab: (item, pertanyaan, hasil).
    pub pending: Option<Pending>,
    pending_listed: usize,
    pending_listed_rx: Option<Receiver<usize>>,
    pub chat_open: bool,
    pub chat_input: String,
    pub chat_cursor: usize,
    /// Dihitung dari bawah: 0 berarti pesan terbaru.
    pub chat_scroll: u16,
    pub chat_tick: usize,
    layout_width: Cell<u16>,
    tree: TreeState,
}

impl App {
    pub fn new(cfg: Config, home: PathBuf) -> Self {
        let dry_run = cfg.dry_run;
        let mut app = App {
            cfg,
            home,
            items: Vec::new(),
            disk: None,
            reading_disk: None,
            scanning: None,
            category: 0,
            cursor: 0,
            focus: Focus::Findings,
            selected: BTreeSet::new(),
            selection: Selection::new(),
            dry_run,
            mode: Mode::List,
            quit: false,
            update_available: None,
            checking_update: None,
            status: ai::Status::Checking,
            checking: None,
            chat: Vec::new(),
            chat_listed: Vec::new(),
            pending: None,
            pending_listed: 0,
            pending_listed_rx: None,
            chat_open: false,
            preview: None,
            hscroll: Cell::new(0),
            chat_input: String::new(),
            chat_cursor: 0,
            chat_scroll: 0,
            chat_tick: 0,
            layout_width: Cell::new(0),
            tree: TreeState::new(),
        };
        app.check_claude();
        app.rescan();
        // Pratinjau terbuka sejak awal.
        app.preview = Some(app.load_pane(None, false));
        app
    }

    pub fn set_layout_width(&self, width: u16) {
        self.layout_width.set(width);
        if let Mode::Ask { focused } = &self.mode {
            if width < WIDE_CHAT_WIDTH {
                focused.set(true);
            }
        }
    }

    pub fn wide_chat(&self) -> bool {
        self.layout_width.get() >= WIDE_CHAT_WIDTH
    }

    pub fn chat_focused(&self) -> bool {
        matches!(&self.mode, Mode::Ask { focused } if focused.get() || !self.wide_chat())
    }

    pub fn focus_chat(&mut self) {
        if let Mode::Ask { focused } = &self.mode {
            focused.set(true);
            if let Some(pane) = &self.preview {
                pane.focused.set(false);
            }
        }
    }

    pub fn focus_list(&mut self, focus: Focus) {
        self.focus = focus;
        if let Some(pane) = &self.preview {
            pane.focused.set(false);
        }
        if let Mode::Ask { focused } = &self.mode {
            if self.wide_chat() {
                focused.set(false);
            }
        }
    }

    pub fn turn_listed(&self, index: usize) -> usize {
        self.chat_listed.get(index).copied().unwrap_or(0)
    }

    pub fn pending_listed(&self) -> usize {
        if self.pending.is_some() {
            self.pending_listed
        } else {
            0
        }
    }

    pub fn scroll_chat(&mut self, delta: i16) {
        self.chat_scroll = self.chat_scroll.saturating_add_signed(delta);
    }

    fn clear_chat_input(&mut self) {
        self.chat_input.clear();
        self.chat_cursor = 0;
    }

    fn chat_len(&self) -> usize {
        self.chat_input.chars().count()
    }

    fn chat_byte_index(&self, char_idx: usize) -> usize {
        self.chat_input
            .char_indices()
            .nth(char_idx)
            .map_or(self.chat_input.len(), |(byte_idx, _)| byte_idx)
    }

    fn insert_chat_char(&mut self, c: char) {
        let idx = self.chat_cursor.min(self.chat_len());
        let byte_idx = self.chat_byte_index(idx);
        self.chat_input.insert(byte_idx, c);
        self.chat_cursor = idx + 1;
    }

    fn backspace_chat(&mut self) {
        let idx = self.chat_cursor.min(self.chat_len());
        if idx > 0 {
            let prev = idx - 1;
            let byte_idx = self.chat_byte_index(prev);
            self.chat_input.remove(byte_idx);
            self.chat_cursor = prev;
        } else {
            self.chat_cursor = 0;
        }
    }

    fn delete_chat(&mut self) {
        let len = self.chat_len();
        let idx = self.chat_cursor.min(len);
        if idx < len {
            let byte_idx = self.chat_byte_index(idx);
            self.chat_input.remove(byte_idx);
        }
        self.chat_cursor = idx;
    }

    fn move_chat_word_left(&mut self) {
        let chars: Vec<char> = self.chat_input.chars().collect();
        let mut i = self.chat_cursor.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        self.chat_cursor = i;
    }

    fn move_chat_word_right(&mut self) {
        let chars: Vec<char> = self.chat_input.chars().collect();
        let len = chars.len();
        let mut i = self.chat_cursor.min(len);
        while i < len && chars[i].is_whitespace() {
            i += 1;
        }
        while i < len && !chars[i].is_whitespace() {
            i += 1;
        }
        self.chat_cursor = i;
    }

    fn close_chat(&mut self) {
        self.chat_open = false;
        self.clear_chat_input();
        self.chat_scroll = 0;
        self.mode = Mode::List;
    }

    fn return_mode(&self) -> Mode {
        if self.chat_open {
            Mode::Ask {
                focused: Cell::new(!self.wide_chat()),
            }
        } else {
            Mode::List
        }
    }

    /// Claude pasti tidak bisa menjawab. Status belum jelas tidak memblokir.
    pub fn chat_blocked(&self) -> bool {
        matches!(self.status, ai::Status::NotLoggedIn | ai::Status::Missing)
    }

    pub fn check_claude(&mut self) {
        if !self.cfg.ai.enabled || self.checking.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let home = self.home.clone();
        let command = self.cfg.ai.command.clone();
        thread::spawn(move || tx.send(ai::status(&home, &command)));
        // Selama cek ulang, status yang memblokir dipertahankan sampai ada jawaban baru.
        if !self.chat_blocked() {
            self.status = ai::Status::Checking;
        }
        self.checking = Some(rx);
    }

    pub fn disk_loading(&self) -> bool {
        self.reading_disk.is_some()
    }

    pub fn start_update_check(&mut self) {
        self.start_update_check_with("curl");
    }

    pub fn start_update_check_with(&mut self, command: &str) {
        if !self.cfg.update.check {
            return;
        }
        self.checking_update = Some(update::spawn(command, env!("CARGO_PKG_VERSION")));
    }

    fn refresh_disk(&mut self) {
        let (tx, rx) = channel();
        let home = self.home.clone();
        thread::spawn(move || {
            let _ = tx.send(disk::read(&home));
        });
        self.reading_disk = Some(rx);
    }

    pub fn rescan(&mut self) {
        self.refresh_disk();
        let (tx, rx) = channel();
        let (home, rules) = (self.home.clone(), self.cfg.rules());
        thread::spawn(move || {
            for rule in rules {
                if let Some(item) = scan::scan_rule(&home, rule) {
                    if tx.send(item).is_err() {
                        return;
                    }
                }
            }
        });
        self.items.clear();
        self.selected.clear();
        self.selection.clear();
        self.tree.clear();
        self.cursor = 0;
        self.scanning = Some(rx);
    }

    /// Dipanggil tiap putaran untuk mengambil hasil kerja di latar belakang.
    pub fn tick(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let before_id = self.current_row().map(|r| r.id);
        let mut list_changed = false;
        while let Some(rx) = &self.scanning {
            match rx.try_recv() {
                Ok(item) => {
                    self.items.push(item);
                    list_changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.items.sort_by_key(|i| std::cmp::Reverse(i.bytes));
                    self.scanning = None;
                    list_changed = true;
                }
            }
        }
        if self.tree.poll() {
            list_changed = true;
        }
        if list_changed {
            let rows = self.tree_rows();
            if let Some(id) = before_id {
                if let Some(pos) = rows.iter().position(|r| r.id == id) {
                    self.cursor = pos;
                } else {
                    self.cursor = self.cursor.min(rows.len().saturating_sub(1));
                }
            } else {
                self.cursor = self.cursor.min(rows.len().saturating_sub(1));
            }
        }
        let mut failed = false;
        if let Mode::Confirm {
            rules, computing, plan, ..
        } = &mut self.mode
        {
            match computing.as_ref().map(Receiver::try_recv) {
                Some(Ok((shown, planned))) => {
                    *rules = shown;
                    *plan = planned;
                    *computing = None;
                }
                Some(Err(TryRecvError::Disconnected)) => failed = true,
                Some(Err(TryRecvError::Empty)) | None => {}
            }
        }
        if failed {
            self.mode = Mode::Report(ReportView::new(
                "Nothing was moved",
                vec!["Confirmation cancelled: check failed. Nothing was moved.".into()],
            ));
        }
        self.sync_preview();
        if let Some(pane) = &mut self.preview {
            if let Some(loaded) = pane.loading.as_ref().and_then(|rx| rx.try_recv().ok()) {
                pane.content = Some(loaded);
                pane.loading = None;
            }
        }
        if let Some(status) = self.checking.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.status = status;
            self.checking = None;
        }
        if let Some(rx) = &self.reading_disk {
            match rx.try_recv() {
                Ok(disk) => {
                    self.disk = disk;
                    self.reading_disk = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.reading_disk = None,
            }
        }
        if let Some(rx) = &self.checking_update {
            match rx.try_recv() {
                Ok(version) => {
                    if version.is_some() {
                        self.update_available = version;
                    }
                    self.checking_update = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.checking_update = None,
            }
        }
        if self.pending.is_none() {
            self.pending_listed = 0;
            self.pending_listed_rx = None;
        } else if let Some(rx) = &self.pending_listed_rx {
            match rx.try_recv() {
                Ok(count) => {
                    self.pending_listed = count;
                    self.pending_listed_rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.pending_listed_rx = None,
            }
        }
        // Jawaban tetap diterima walau jendela chat sudah ditutup.
        let done = self.pending.as_ref().and_then(|(_, _, rx)| match rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("Chat process stopped unexpectedly.".into())),
        });
        if let Some(result) = done {
            if let Some(rx) = self.pending_listed_rx.take() {
                if let Ok(count) = rx.try_recv() {
                    self.pending_listed = count;
                }
            }
            if let Some((item, question, _)) = self.pending.take() {
                let listed = std::mem::take(&mut self.pending_listed);
                self.chat_tick = 0;
                let ok = result.is_ok();
                if !ok {
                    self.check_claude();
                }
                let answer = result.unwrap_or_else(|e| e);
                self.chat_listed.resize(self.chat.len(), 0);
                self.chat.push(ai::Turn {
                    item,
                    question,
                    answer,
                    ok,
                });
                self.chat_listed.push(listed);
            }
        } else if self.pending.is_some() {
            self.chat_tick = self.chat_tick.wrapping_add(1);
        }
    }

    pub fn categories(&self) -> Vec<String> {
        let mut out = vec![ALL.to_string()];
        for c in ["Android", "Xcode", "Packages", "System", "Custom"] {
            if self.items.iter().any(|i| i.rule.category == c) {
                out.push(c.into());
            }
        }
        out
    }

    pub fn visible(&self) -> Vec<&Item> {
        let categories = self.categories();
        let current = categories.get(self.category).map_or(ALL, String::as_str);
        self.items
            .iter()
            .filter(|i| current == ALL || i.rule.category == current)
            .collect()
    }

    pub fn tree_rows(&self) -> Vec<TreeRow> {
        let visible = self.visible();
        self.tree.rows(&visible)
    }

    pub fn current_row(&self) -> Option<TreeRow> {
        self.tree_rows().into_iter().nth(self.cursor)
    }

    pub fn current(&self) -> Option<&Item> {
        let visible = self.visible();
        let rows = self.tree.rows(&visible);
        let row = rows.get(self.cursor)?;
        visible.get(row.item_idx).copied()
    }

    pub fn row_mark(&self, item: &Item, row: &TreeRow) -> CheckMark {
        self.selection.row_mark(&self.selected, item, row, &self.tree)
    }

    pub fn current_row_mark(&self) -> CheckMark {
        let visible = self.visible();
        let rows = self.tree.rows(&visible);
        let Some(row) = rows.get(self.cursor) else {
            return CheckMark::Uncheckable;
        };
        let Some(item) = visible.get(row.item_idx) else {
            return CheckMark::Uncheckable;
        };
        self.selection.row_mark(&self.selected, item, row, &self.tree)
    }

    pub fn current_checkable(&self) -> bool {
        self.current_row_mark().is_checkable()
    }

    pub fn enter_action_label(&self) -> Option<&'static str> {
        let visible = self.visible();
        let rows = self.tree.rows(&visible);
        let row = rows.get(self.cursor)?;
        let item = visible.get(row.item_idx)?;
        if row.file_path().is_some() {
            return Some("View ");
        }
        let (_, open) = row.expandable_key(item)?;
        Some(if open { "Close" } else { "Open " })
    }

    fn current_file(&self) -> Option<PathBuf> {
        self.current_row().and_then(|r| r.file_path().map(Path::to_path_buf))
    }

    fn load_pane(&self, file: Option<PathBuf>, focused: bool) -> PreviewPane {
        let mut pane = PreviewPane {
            file: file.clone(),
            path: String::new(),
            content: None,
            loading: None,
            scroll: Cell::new(0),
            max_scroll: Cell::new(0),
            page: Cell::new(10),
            focused: Cell::new(focused),
        };
        if let Some(file) = file {
            let home = self.home.clone();
            pane.path = tree::tilde_path(&home, &file);
            let (tx, rx) = channel();
            thread::spawn(move || tx.send(preview::load(&home, &file)));
            pane.loading = Some(rx);
        }
        pane
    }

    /// Daftar tetap aktif supaya panel bisa mengikuti kursor; Tab pindah ke panel.
    fn open_preview(&mut self, file: PathBuf) {
        self.preview = Some(self.load_pane(Some(file), false));
        if let Mode::Ask { focused } = &self.mode {
            focused.set(false);
        }
    }

    /// Panel mengikuti file yang disorot.
    fn sync_preview(&mut self) {
        let Some(pane) = &self.preview else {
            return;
        };
        let current = self.current_file();
        if current != pane.file {
            let focused = pane.focused.get();
            self.preview = Some(self.load_pane(current, focused));
        }
    }

    fn close_preview(&mut self) {
        self.preview = None;
    }

    pub fn pane_focused(&self) -> bool {
        !self.chat_focused() && self.preview.as_ref().is_some_and(|p| p.focused.get())
    }

    #[cfg(test)]
    pub fn preview_loading(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| p.loading.is_some())
    }

    pub fn scroll_names(&mut self, delta: isize) {
        // Batas atas dipangkas saat digambar, sesudah lebar nama diketahui.
        self.hscroll.set(self.hscroll.get().saturating_add_signed(delta));
    }

    pub fn scroll_preview(&mut self, delta: isize) {
        if let Some(pane) = &self.preview {
            let max = pane.max_scroll.get();
            pane.scroll
                .set(pane.scroll.get().min(max).saturating_add_signed(delta).min(max));
        }
    }

    fn on_pane_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.close_preview();
            return;
        }
        let Some(pane) = &self.preview else {
            return;
        };
        // Tombol chat tetap berlaku dari panel ini.
        if self.cfg.ai.enabled && !command(&key) && key.code == KeyCode::Char(self.cfg.keys.ask) {
            pane.focused.set(false);
            self.on_list_key(key);
            return;
        }
        let page = isize::try_from(pane.page.get()).unwrap_or(10);
        let (up, down) = (self.cfg.keys.up, self.cfg.keys.down);
        match key.code {
            KeyCode::Tab => {
                pane.focused.set(false);
                self.focus_chat();
            }
            KeyCode::Up => self.scroll_preview(-1),
            KeyCode::Down => self.scroll_preview(1),
            KeyCode::PageUp => self.scroll_preview(-page),
            KeyCode::PageDown => self.scroll_preview(page),
            KeyCode::Char(c) if !command(&key) && c == up => self.scroll_preview(-1),
            KeyCode::Char(c) if !command(&key) && c == down => self.scroll_preview(1),
            _ => {}
        }
    }

    pub fn toggle_expand(&mut self) {
        let (key, item_cloned) = {
            let visible = self.visible();
            let rows = self.tree.rows(&visible);
            let Some(row) = rows.get(self.cursor) else {
                return;
            };
            let Some(item) = visible.get(row.item_idx) else {
                return;
            };
            let Some((key, _)) = row.expandable_key(item) else {
                return;
            };
            (key, (*item).clone())
        };
        let before_id = self.current_row().map(|r| r.id);
        let home = self.home.clone();
        self.tree.toggle(&home, &item_cloned, key);
        let rows = self.tree_rows();
        if let Some(id) = before_id {
            if let Some(pos) = rows.iter().position(|r| r.id == id) {
                self.cursor = pos;
            } else {
                self.cursor = self.cursor.min(rows.len().saturating_sub(1));
            }
        }
    }

    pub fn current_selected(&self) -> bool {
        self.current_row_mark() == CheckMark::Checked
    }

    pub fn all_safe_selected(&self) -> bool {
        Selection::all_safe_whole(&self.visible(), &self.selected)
    }

    pub fn has_selection(&self) -> bool {
        self.selection.has_any(&self.items, &self.selected)
    }

    pub fn selected_bytes(&self) -> u64 {
        self.selection.selected_bytes(&self.items, &self.selected)
    }

    pub fn chosen(&self) -> Vec<Item> {
        self.selection.chosen(&self.items, &self.selected)
    }

    pub fn move_cursor(&mut self, delta: isize) {
        let last = self.tree_rows().len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(delta).min(last);
    }

    pub fn move_category(&mut self, delta: isize) {
        let last = self.categories().len().saturating_sub(1);
        let next = self.category.saturating_add_signed(delta).min(last);
        self.set_category(next);
    }

    pub fn move_focused(&mut self, delta: isize) {
        match self.focus {
            Focus::Categories => self.move_category(delta),
            Focus::Findings => self.move_cursor(delta),
        }
    }

    pub fn set_category(&mut self, index: usize) {
        let next = index.min(self.categories().len().saturating_sub(1));
        if next != self.category {
            self.category = next;
            self.cursor = 0;
        }
    }

    pub fn toggle(&mut self) {
        let (item_cloned, row_cloned) = {
            let visible = self.visible();
            let rows = self.tree.rows(&visible);
            let Some(row) = rows.get(self.cursor) else {
                return;
            };
            let Some(item) = visible.get(row.item_idx) else {
                return;
            };
            ((*item).clone(), row.clone())
        };
        self.selection
            .toggle_row(&mut self.selected, &item_cloned, &row_cloned, &self.tree);
    }

    pub fn scroll_confirm(&mut self, delta: isize) {
        let Mode::Confirm { scroll, max_scroll, .. } = &self.mode else {
            return;
        };
        let cur = match max_scroll.get() {
            Some(max) => scroll.get().min(max),
            None => scroll.get(),
        };
        let next = cur.saturating_add_signed(delta);
        let next = match max_scroll.get() {
            Some(max) => next.min(max),
            None => next,
        };
        scroll.set(next);
    }

    /// True saat layar konfirmasi masih menghitung ukuran/pemeriksaan di latar belakang.
    #[allow(dead_code)]
    pub fn confirm_computing(&self) -> bool {
        matches!(&self.mode, Mode::Confirm { computing: Some(_), .. })
    }

    /// Menangani klik/gulir mouse berdasarkan area hasil `ui::draw`.
    pub fn on_mouse(&mut self, mouse: MouseEvent, areas: &crate::ui::Areas) {
        self.route_mouse(mouse, areas);
        self.sync_preview();
    }

    fn route_mouse(&mut self, mouse: MouseEvent, areas: &crate::ui::Areas) {
        if matches!(self.mode, Mode::Confirm { .. }) {
            match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll_confirm(-1),
                MouseEventKind::ScrollDown => self.scroll_confirm(1),
                _ => {}
            }
            return;
        }
        if matches!(self.mode, Mode::Report(_)) {
            match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll_report(-1),
                MouseEventKind::ScrollDown => self.scroll_report(1),
                _ => {}
            }
            return;
        }
        if !matches!(self.mode, Mode::List | Mode::Ask { .. }) {
            return;
        }
        let at = Position::new(mouse.column, mouse.row);
        let narrow_chat = self.chat_open && !self.wide_chat();
        if let Some(pane) = self.preview.as_ref().filter(|_| !narrow_chat) {
            if areas.preview.is_some_and(|r| r.contains(at)) {
                if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                    pane.focused.set(true);
                    if let Mode::Ask { focused } = &self.mode {
                        focused.set(false);
                    }
                }
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.scroll_preview(-1),
                    MouseEventKind::ScrollDown => self.scroll_preview(1),
                    _ => {}
                }
                return;
            }
        }
        let in_chat = areas.chat.is_some_and(|r| r.contains(at));
        match mouse.kind {
            MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => {
                if !narrow_chat && areas.list.contains(at) {
                    let left = matches!(mouse.kind, MouseEventKind::ScrollLeft);
                    self.scroll_names(if left { -NAME_STEP } else { NAME_STEP });
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = matches!(mouse.kind, MouseEventKind::ScrollUp);
                let delta = if up { -1 } else { 1 };
                if in_chat {
                    self.focus_chat();
                    self.scroll_chat(if up { 1 } else { -1 });
                } else if !narrow_chat && areas.sidebar.contains(at) {
                    self.focus_list(Focus::Categories);
                    self.move_category(delta);
                } else if !narrow_chat && areas.list.contains(at) {
                    self.focus_list(Focus::Findings);
                    self.move_cursor(delta);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if in_chat {
                    self.focus_chat();
                } else if !narrow_chat && areas.list.contains(at) {
                    self.focus_list(Focus::Findings);
                    if mouse.row > areas.list.y && mouse.row + 1 < areas.list.bottom() {
                        let row_idx = areas.list_offset + usize::from(mouse.row - areas.list.y - 1);
                        let hit = {
                            let visible = self.visible();
                            let rows = self.tree.rows(&visible);
                            rows.get(row_idx).map(|row| {
                                visible
                                    .get(row.item_idx)
                                    .and_then(|item| row.marker_col(item))
                                    // Penanda ikut bergeser bersama nama; yang tergeser keluar tidak bisa diklik.
                                    .and_then(|c| c.checked_sub(self.hscroll.get()))
                                    .filter(|c| *c >= crate::ui::NAME_COLUMN)
                                    .and_then(|c| u16::try_from(c).ok())
                                    .map(|c| areas.list.x.saturating_add(1).saturating_add(c))
                            })
                        };
                        if let Some(marker_x) = hit {
                            self.cursor = row_idx;
                            if mouse.column > areas.list.x && mouse.column <= areas.list.x + 3 {
                                self.toggle();
                            } else if marker_x == Some(mouse.column) {
                                self.toggle_expand();
                            }
                        }
                    }
                } else if !narrow_chat && areas.sidebar.contains(at) {
                    self.focus_list(Focus::Categories);
                    if mouse.row > areas.sidebar.y && mouse.row + 1 < areas.sidebar.bottom() {
                        // Tiap kategori memakai dua baris.
                        let row = areas.sidebar_offset + usize::from(mouse.row - areas.sidebar.y - 1) / 2;
                        if row < self.categories().len() {
                            self.set_category(row);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn prepare_confirm(&self) -> Mode {
        let home = self.home.clone();
        let chosen = self.chosen();
        let all = self.items.clone();
        let (tx, rx) = channel();
        thread::spawn(move || {
            #[cfg(test)]
            notify_confirm_compute(&home);
            let plan = clean::plan(&home, &chosen, &all);
            let rules = tree::confirm_rules(&home, &plan);
            let _ = tx.send((rules, plan));
        });
        Mode::Confirm {
            rules: Vec::new(),
            computing: Some(rx),
            plan: Vec::new(),
            scroll: Cell::new(0),
            max_scroll: Cell::new(None),
            page: Cell::new(10),
        }
    }

    fn send_question(&mut self, question: String) {
        let item = self.current().cloned();
        let name = item.as_ref().map_or_else(|| "general".into(), |i| i.rule.name.clone());
        let home = self.home.clone();
        let command = self.cfg.ai.command.clone();
        let model = self.cfg.ai.model.clone();
        let share_listing = self.cfg.ai.share_listing;
        let turns = self.chat.clone();
        let q = question.clone();
        let (tx, rx) = channel();
        let (listed_tx, listed_rx) = if share_listing && item.is_some() {
            let (ltx, lrx) = channel();
            (Some(ltx), Some(lrx))
        } else {
            (None, None)
        };
        thread::spawn(move || {
            let prompt = if share_listing {
                if let Some(ref item) = item {
                    let entries = listing::build(&home, item);
                    if let Some(ltx) = listed_tx {
                        let _ = ltx.send(entries.len());
                    }
                    ai::prompt_with_listing(&home, Some(item), &entries, &turns, &q)
                } else {
                    ai::prompt(&home, None, &turns, &q)
                }
            } else {
                ai::prompt(&home, item.as_ref(), &turns, &q)
            };
            let _ = tx.send(ai::ask(&home, &command, &model, &prompt));
        });
        self.pending = Some((name, question, rx));
        self.pending_listed = 0;
        self.pending_listed_rx = listed_rx;
        self.chat_tick = 0;
        self.clear_chat_input();
        self.chat_scroll = 0;
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        if command(&key) && letter(&key) == Some(self.cfg.keys.quit) {
            self.quit = true;
            return;
        }
        match &self.mode {
            _ if self.chat_focused() => self.on_ask_key(key),
            _ if self.pane_focused() => self.on_pane_key(key),
            Mode::List => self.on_list_key(key),
            Mode::Confirm { .. } => self.on_confirm_key(key),
            Mode::Report(_) => self.on_report_key(key),
            Mode::Ask { .. } => self.on_list_key(key),
        }
        self.sync_preview();
    }

    pub fn scroll_report(&mut self, delta: isize) {
        if let Mode::Report(view) = &self.mode {
            let max = view.max_scroll.get();
            view.scroll
                .set(view.scroll.get().min(max).saturating_add_signed(delta).min(max));
        }
    }

    /// Tombol gulir menggulir; tombol lain menutup.
    fn on_report_key(&mut self, key: KeyEvent) {
        let Mode::Report(view) = &self.mode else {
            return;
        };
        let page = isize::try_from(view.page.get()).unwrap_or(10);
        let (up, down) = (self.cfg.keys.up, self.cfg.keys.down);
        match key.code {
            KeyCode::Up => self.scroll_report(-1),
            KeyCode::Down => self.scroll_report(1),
            KeyCode::PageUp => self.scroll_report(-page),
            KeyCode::PageDown => self.scroll_report(page),
            KeyCode::Char(c) if !command(&key) && c == up => self.scroll_report(-1),
            KeyCode::Char(c) if !command(&key) && c == down => self.scroll_report(1),
            _ => self.mode = self.return_mode(),
        }
    }

    fn on_confirm_key(&mut self, key: KeyEvent) {
        let (page, is_computing) = match &self.mode {
            Mode::Confirm { page, computing, .. } => (isize::try_from(page.get()).unwrap_or(10), computing.is_some()),
            _ => return,
        };
        let up = self.cfg.keys.up;
        let down = self.cfg.keys.down;
        // Hanya y yang melanjutkan (setelah perhitungan selesai); tombol gulir menggulir, tombol lain membatalkan.
        match key.code {
            // Hanya y polos: Ctrl/Cmd/Alt+y membatalkan seperti tombol lain.
            KeyCode::Char('y')
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL
                        | KeyModifiers::ALT
                        | KeyModifiers::SUPER
                        | KeyModifiers::META
                        | KeyModifiers::HYPER,
                ) =>
            {
                if !is_computing {
                    if let Mode::Confirm { plan, .. } = &self.mode {
                        let report = clean::run_plan(&self.home, plan, self.dry_run);
                        if !self.dry_run {
                            self.rescan();
                        }
                        self.mode = Mode::Report(ReportView::from_outcome(&report));
                    }
                }
            }
            KeyCode::Up => self.scroll_confirm(-1),
            KeyCode::Down => self.scroll_confirm(1),
            KeyCode::PageUp => self.scroll_confirm(-page),
            KeyCode::PageDown => self.scroll_confirm(page),
            KeyCode::Char(c) if !command(&key) && c == up => self.scroll_confirm(-1),
            KeyCode::Char(c) if !command(&key) && c == down => self.scroll_confirm(1),
            _ => self.mode = self.return_mode(),
        }
    }

    fn on_list_key(&mut self, key: KeyEvent) {
        let code = key.code;
        let k = &self.cfg.keys;
        let count = self.categories().len();
        match code {
            KeyCode::Esc if self.chat_open => self.close_chat(),
            KeyCode::Esc => self.close_preview(),
            KeyCode::Left if key.modifiers.contains(KeyModifiers::SHIFT) => self.scroll_names(-NAME_STEP),
            KeyCode::Right if key.modifiers.contains(KeyModifiers::SHIFT) => self.scroll_names(NAME_STEP),
            KeyCode::Enter if self.focus == Focus::Findings => match self.current_file() {
                Some(file) => self.open_preview(file),
                None => self.toggle_expand(),
            },
            KeyCode::Up => self.move_focused(-1),
            KeyCode::Down => self.move_focused(1),
            KeyCode::Left => self.focus = Focus::Categories,
            KeyCode::Right => self.focus = Focus::Findings,
            KeyCode::Tab => {
                if let Some(pane) = &self.preview {
                    pane.focused.set(true);
                    if let Mode::Ask { focused } = &self.mode {
                        focused.set(false);
                    }
                } else if self.chat_open && self.wide_chat() {
                    self.focus_chat();
                } else {
                    self.set_category((self.category + 1) % count);
                }
            }
            KeyCode::BackTab => self.set_category((self.category + count - 1) % count),
            _ if command(&key) => match letter(&key) {
                Some(c) if c == k.dry_run => self.dry_run = !self.dry_run,
                Some(c) if c == k.rescan => {
                    self.rescan();
                    self.check_claude();
                }
                Some(c) if c == k.select_safe => {
                    let visible: Vec<Item> = self.visible().into_iter().cloned().collect();
                    let refs: Vec<&Item> = visible.iter().collect();
                    self.selection.toggle_safe(&refs, &mut self.selected);
                }
                Some(c) if c == k.clean && self.scanning.is_none() && self.has_selection() => {
                    self.mode = self.prepare_confirm();
                }
                _ => {}
            },
            KeyCode::Char(c) if c == k.up => self.move_focused(-1),
            KeyCode::Char(c) if c == k.down => self.move_focused(1),
            KeyCode::Char(c) if c == k.toggle => {
                if self.focus == Focus::Findings {
                    self.toggle();
                }
            }
            KeyCode::Char(c) if c == k.ask && self.cfg.ai.enabled => {
                if self.chat_open {
                    self.focus_chat();
                } else {
                    self.chat_open = true;
                    self.clear_chat_input();
                    self.chat_scroll = 0;
                    self.mode = Mode::Ask {
                        focused: Cell::new(true),
                    };
                }
                if self.status != ai::Status::Ready {
                    self.check_claude();
                }
            }
            _ => {}
        }
    }

    fn on_ask_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.close_chat();
            return;
        }
        // Ctrl/Cmd+delete menghapus obrolan. Banyak terminal mengirim Ctrl+delete sebagai Ctrl+H.
        if command(&key) {
            if matches!(key.code, KeyCode::Backspace | KeyCode::Delete) || letter(&key) == Some('h') {
                self.chat.clear();
                self.chat_listed.clear();
                self.pending = None;
                self.pending_listed = 0;
                self.pending_listed_rx = None;
                self.chat_tick = 0;
            } else if key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT) {
                match letter(&key) {
                    Some('a') => self.chat_cursor = 0,
                    Some('e') => self.chat_cursor = self.chat_len(),
                    _ => {}
                }
            }
            return;
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Left | KeyCode::Char('b' | 'B') => self.move_chat_word_left(),
                KeyCode::Right | KeyCode::Char('f' | 'F') => self.move_chat_word_right(),
                _ => {}
            }
            return;
        }
        if key.code == KeyCode::Tab {
            if self.wide_chat() {
                self.focus_list(Focus::Findings);
            }
            return;
        }
        if key.code == KeyCode::Enter {
            if self.chat_blocked() {
                // Tidak ada yang dikirim atau dibaca; ketikan tetap. Cek ulang kalau user sudah login.
                self.chat_scroll = 0;
                self.check_claude();
            } else if self.pending.is_none() {
                let question = self.chat_input.trim().to_string();
                if !question.is_empty() {
                    self.send_question(question);
                }
            }
            return;
        }
        match key.code {
            KeyCode::Char(c) => self.insert_chat_char(c),
            KeyCode::Backspace => self.backspace_chat(),
            KeyCode::Delete => self.delete_chat(),
            KeyCode::Left => self.chat_cursor = self.chat_cursor.min(self.chat_len()).saturating_sub(1),
            KeyCode::Right => self.chat_cursor = self.chat_cursor.saturating_add(1).min(self.chat_len()),
            KeyCode::Home => self.chat_cursor = 0,
            KeyCode::End => self.chat_cursor = self.chat_len(),
            KeyCode::Up => self.chat_scroll = self.chat_scroll.saturating_add(1),
            KeyCode::Down => self.chat_scroll = self.chat_scroll.saturating_sub(1),
            _ => {}
        }
    }
}

/// Ctrl, atau Cmd kalau terminalnya meneruskan tombol itu.
fn command(key: &KeyEvent) -> bool {
    key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
}

fn letter(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c) => Some(c.to_ascii_lowercase()),
        _ => None,
    }
}

#[cfg(test)]
type LoadHook = std::sync::Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
#[derive(Clone, Copy)]
enum HookKind {
    TreeLoad,
    ConfirmCompute,
}

#[cfg(test)]
fn hook_store(kind: HookKind) -> &'static std::sync::Mutex<Vec<(PathBuf, LoadHook)>> {
    use std::sync::{Mutex, OnceLock};
    static TREE_HOOKS: OnceLock<Mutex<Vec<(PathBuf, LoadHook)>>> = OnceLock::new();
    static CONFIRM_HOOKS: OnceLock<Mutex<Vec<(PathBuf, LoadHook)>>> = OnceLock::new();
    match kind {
        HookKind::TreeLoad => TREE_HOOKS.get_or_init(|| Mutex::new(Vec::new())),
        HookKind::ConfirmCompute => CONFIRM_HOOKS.get_or_init(|| Mutex::new(Vec::new())),
    }
}

#[cfg(test)]
pub(crate) struct HookGuard {
    kind: HookKind,
    home: PathBuf,
}

#[cfg(test)]
impl Drop for HookGuard {
    fn drop(&mut self) {
        let mut hooks = hook_store(self.kind).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = hooks.iter().position(|(h, _)| h == &self.home) {
            hooks.remove(pos);
        }
    }
}

#[cfg(test)]
fn register_hook(kind: HookKind, home: impl Into<PathBuf>, f: impl Fn() + Send + Sync + 'static) -> HookGuard {
    let home = home.into();
    hook_store(kind)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((home.clone(), std::sync::Arc::new(f)));
    HookGuard { kind, home }
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn on_tree_load_for(home: impl Into<PathBuf>, f: impl Fn() + Send + Sync + 'static) -> HookGuard {
    register_hook(HookKind::TreeLoad, home, f)
}

#[cfg(test)]
pub(crate) fn on_confirm_compute_for(home: impl Into<PathBuf>, f: impl Fn() + Send + Sync + 'static) -> HookGuard {
    register_hook(HookKind::ConfirmCompute, home, f)
}

/// Dipanggil di awal thread latar belakang pembacaan anak pohon (khusus uji).
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn notify_tree_load(home: &std::path::Path) {
    let hook = hook_store(HookKind::TreeLoad)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(h, _)| h.as_path() == home)
        .map(|(_, f)| std::sync::Arc::clone(f));
    if let Some(hook) = hook {
        hook();
    }
}

/// Dipanggil di awal thread latar belakang perhitungan konfirmasi (khusus uji).
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn notify_confirm_compute(home: &std::path::Path) {
    let hook = hook_store(HookKind::ConfirmCompute)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(h, _)| h.as_path() == home)
        .map(|(_, f)| std::sync::Arc::clone(f));
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Rule;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::fs;
    use std::time::Duration;

    /// Uji lama menguji tampilan dengan pratinjau tertutup (sesudah Esc).
    fn closed_app(cfg: Config, home: PathBuf) -> App {
        let mut app = App::new(cfg, home);
        app.preview = None;
        app
    }

    /// Keadaan saat aplikasi baru dibuka.
    #[allow(dead_code)]
    fn reopen_pane(app: &mut App) {
        app.preview = Some(app.load_pane(None, false));
    }

    fn fake_home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sapujagat-app-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn confirm_app(name: &str) -> App {
        let home = fake_home(name);
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        let clean_key = cfg.keys.clean;
        let mut app = closed_app(cfg, home.clone());
        while app.scanning.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }

        let brew = home.join("Library/Caches/Homebrew");
        fs::create_dir_all(brew.join("aaa-kunci")).unwrap();
        fs::write(brew.join("aaa-kunci/release.jks"), b"kunci").unwrap();
        for i in 0..60 {
            fs::write(brew.join(format!("entri-{i:02}")), b"cache").unwrap();
        }

        let rule = Rule {
            id: "uji-brew".into(),
            category: "Packages".into(),
            name: "Cache Homebrew".into(),
            path: "Library/Caches/Homebrew".into(),
            level: Level::Aman,
            note: String::new(),
            busy: None,
        };
        let item = scan::scan_rule(&home, rule).unwrap();
        let id = item.rule.id.clone();
        app.items = vec![item];
        app.selected.clear();
        app.selected.insert(id);

        app.on_key(KeyEvent::new(KeyCode::Char(clean_key), KeyModifiers::CONTROL));
        wait_confirm(&mut app);
        app
    }

    fn render_lines(app: &App) -> Vec<String> {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                crate::ui::draw(f, app);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect()
    }

    #[test]
    fn confirm_popup_shows_target_paths_and_skipped_keystore() {
        let app = confirm_app("confirm-paths");
        assert!(
            !matches!(app.mode, Mode::List | Mode::Report(_)),
            "Ctrl+clean harus membuka mode konfirmasi"
        );

        let lines = render_lines(&app);
        let screen = lines.join("\n");
        assert!(
            screen.contains("~/Library/Caches/Homebrew/entri-00"),
            "popup konfirmasi harus menampilkan path ~/Library/Caches/Homebrew/entri-00:\n{screen}"
        );

        let keystore_line = lines
            .iter()
            .find(|line| line.contains("aaa-kunci"))
            .unwrap_or_else(|| panic!("popup konfirmasi harus menampilkan entri aaa-kunci:\n{screen}"));
        let lower = keystore_line.to_lowercase();
        assert!(
            lower.contains("skipped") && lower.contains("contains a keystore"),
            "baris aaa-kunci harus menyebut 'skipped' dan 'contains a keystore', dapat: {keystore_line}"
        );
    }

    #[test]
    fn confirm_popup_scrolls_and_cancels_on_other_key() {
        let mut app = confirm_app("confirm-scroll");
        assert!(
            !matches!(app.mode, Mode::List | Mode::Report(_)),
            "Ctrl+clean harus membuka mode konfirmasi"
        );

        for _ in 0..200 {
            app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        assert!(
            !matches!(app.mode, Mode::List | Mode::Report(_)),
            "KeyCode::Down tidak boleh menutup mode konfirmasi"
        );
        let down_screen = render_lines(&app).join("\n");
        assert!(
            down_screen.contains("entri-59"),
            "setelah digulir ke bawah, entri-59 harus terlihat:\n{down_screen}"
        );
        assert!(
            !down_screen.contains("entri-00"),
            "setelah digulir ke bawah, entri-00 seharusnya sudah tergulir keluar:\n{down_screen}"
        );

        for _ in 0..200 {
            app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        }
        assert!(
            !matches!(app.mode, Mode::List | Mode::Report(_)),
            "KeyCode::Up tidak boleh menutup mode konfirmasi"
        );
        let up_screen = render_lines(&app).join("\n");
        assert!(
            up_screen.contains("~/Library/Caches/Homebrew/entri-00"),
            "setelah digulir ke atas, ~/Library/Caches/Homebrew/entri-00 harus terlihat kembali:\n{up_screen}"
        );

        app.on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(
            matches!(app.mode, Mode::List),
            "tombol lain seperti 'x' harus membatalkan konfirmasi ke Mode::List"
        );
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn make_item(home: &std::path::Path, id: &str, category: &str, name: &str, bytes: u64) -> Item {
        let root = home.join(id);
        Item {
            rule: Rule {
                id: id.into(),
                category: category.into(),
                name: name.into(),
                path: id.into(),
                level: Level::Aman,
                note: format!("Catatan untuk {name}"),
                busy: None,
            },
            roots: vec![root.clone()],
            targets: vec![root.join("cache")],
            bytes,
            unreadable: false,
        }
    }

    fn panel_app(name: &str, preset: &str) -> App {
        let home = fake_home(name);
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.theme.preset = preset.into();
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let mut app = closed_app(cfg, home.clone());
        while app.scanning.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        app.items = vec![
            make_item(&home, "android-1", "Android", "Android Cache 1", 900_000),
            make_item(&home, "android-2", "Android", "Android Cache 2", 800_000),
            make_item(&home, "android-3", "Android", "Android Cache 3", 700_000),
            make_item(&home, "paket-1", "Packages", "Paket Cache 1", 600_000),
            make_item(&home, "paket-2", "Packages", "Paket Cache 2", 500_000),
            make_item(&home, "paket-3", "Packages", "Paket Cache 3", 400_000),
            make_item(&home, "sistem-1", "System", "Sistem Cache 1", 300_000),
            make_item(&home, "sistem-2", "System", "Sistem Cache 2", 200_000),
            make_item(&home, "sistem-3", "System", "Sistem Cache 3", 100_000),
        ];
        app.category = 0;
        app.cursor = 0;
        app.selected.clear();
        app
    }

    fn render_frame(app: &App) -> (ratatui::buffer::Buffer, crate::ui::Areas) {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut areas = None;
        terminal
            .draw(|f| {
                areas = Some(crate::ui::draw(f, app));
            })
            .unwrap();
        (terminal.backend().buffer().clone(), areas.unwrap())
    }

    fn panel_corner(buf: &ratatui::buffer::Buffer, area: ratatui::layout::Rect) -> (String, ratatui::style::Style) {
        let cell = &buf[(area.x, area.y)];
        (cell.symbol().to_string(), cell.style())
    }

    fn visible_cell(cell: &ratatui::buffer::Cell) -> (String, ratatui::style::Style) {
        use ratatui::style::Modifier;
        let sym = cell.symbol().to_string();
        let mut style = cell.style();
        if sym == " " && !style.add_modifier.contains(Modifier::REVERSED) {
            style.fg = None;
            style
                .add_modifier
                .remove(Modifier::BOLD | Modifier::DIM | Modifier::ITALIC);
        }
        (sym, style)
    }

    fn row_visible_cells(
        buf: &ratatui::buffer::Buffer,
        area: ratatui::layout::Rect,
        y: u16,
    ) -> Vec<(String, ratatui::style::Style)> {
        ((area.x + 1)..area.right().saturating_sub(1))
            .map(|x| visible_cell(&buf[(x, y)]))
            .collect()
    }

    fn row_visible_styles(
        buf: &ratatui::buffer::Buffer,
        area: ratatui::layout::Rect,
        y: u16,
    ) -> Vec<ratatui::style::Style> {
        row_visible_cells(buf, area, y)
            .into_iter()
            .map(|(_, style)| style)
            .collect()
    }

    #[test]
    fn findings_focused_at_start_and_left_right_switch_focus_without_changing_selection() {
        let mut app = panel_app("focus-left-right", "catppuccin-mocha");
        assert!(matches!(app.mode, Mode::List));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 0);

        // Saat awal, panel temuan yang fokus: Down/j menggerakkan cursor, bukan kategori.
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 1);
        app.on_key(press(KeyCode::Char('j')));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 2);

        // Right saat temuan sudah fokus tidak mengubah kategori maupun cursor.
        app.on_key(press(KeyCode::Right));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 2);
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 1);

        // Left memfokuskan kategori tanpa mengubah kategori atau cursor.
        app.on_key(press(KeyCode::Left));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 1);
        // Left berulang tetap tidak mengubah kategori atau cursor.
        app.on_key(press(KeyCode::Left));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 1);

        // Sekarang kategori yang fokus: Down menggerakkan kategori.
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, 1);

        // Right memfokuskan temuan tanpa mengubah kategori atau cursor.
        app.on_key(press(KeyCode::Right));
        assert_eq!(app.category, 1);
        assert_eq!(app.cursor, 0);
        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, 1);
        assert_eq!(app.cursor, 2);

        // Pindah fokus kiri-kanan mempertahankan kategori dan cursor non-nol.
        app.on_key(press(KeyCode::Left));
        assert_eq!(app.category, 1);
        assert_eq!(app.cursor, 2);
        app.on_key(press(KeyCode::Right));
        assert_eq!(app.category, 1);
        assert_eq!(app.cursor, 2);

        // Panel temuan kembali fokus: Up/k menggerakkan cursor, bukan kategori.
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.category, 1);
        assert_eq!(app.cursor, 1);
        app.on_key(press(KeyCode::Char('k')));
        assert_eq!(app.category, 1);
        assert_eq!(app.cursor, 0);
    }

    #[test]
    fn category_navigation_uses_up_down_and_configured_keys_clamped_preserving_cursor_at_boundaries() {
        let mut app = panel_app("focus-cat-nav", "catppuccin-mocha");
        let last_cat = app.categories().len() - 1;
        assert!(last_cat >= 2, "harus ada minimal dua kategori selain Semua");

        // Geser cursor temuan ke 2, lalu fokuskan kategori di batas atas (0).
        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.cursor, 2);
        app.on_key(press(KeyCode::Left));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 2);

        // Menekan Up dan k di batas atas tidak wrap dan tidak mereset cursor temuan.
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 2);
        app.on_key(press(KeyCode::Char('k')));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 2);

        // Down dan j menggerakkan kategori hingga batas bawah.
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, 1);
        app.on_key(press(KeyCode::Char('j')));
        assert_eq!(app.category, 2);
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, last_cat);

        // Geser cursor temuan di kategori terakhir ke 2, lalu fokuskan kategori.
        app.on_key(press(KeyCode::Right));
        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, last_cat);
        assert_eq!(app.cursor, 2);
        app.on_key(press(KeyCode::Left));
        assert_eq!(app.category, last_cat);
        assert_eq!(app.cursor, 2);

        // Menekan Down dan j di batas bawah tidak wrap dan tidak mereset cursor temuan.
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, last_cat);
        assert_eq!(app.cursor, 2);
        app.on_key(press(KeyCode::Char('j')));
        assert_eq!(app.category, last_cat);
        assert_eq!(app.cursor, 2);

        // Up dan k menggerakkan kategori kembali ke atas.
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.category, last_cat - 1);
        app.on_key(press(KeyCode::Char('k')));
        assert_eq!(app.category, last_cat - 2);
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.category, 0);

        // Tombol up/down hasil konfigurasi juga bekerja di panel yang fokus.
        let mut custom = panel_app("focus-custom-keys", "catppuccin-mocha");
        custom.cfg.keys.up = 'w';
        custom.cfg.keys.down = 's';

        custom.on_key(press(KeyCode::Char('s')));
        assert_eq!(custom.category, 0);
        assert_eq!(custom.cursor, 1);
        custom.on_key(press(KeyCode::Char('s')));
        assert_eq!(custom.category, 0);
        assert_eq!(custom.cursor, 2);
        custom.on_key(press(KeyCode::Char('w')));
        assert_eq!(custom.category, 0);
        assert_eq!(custom.cursor, 1);

        custom.on_key(press(KeyCode::Left));
        custom.on_key(press(KeyCode::Char('w')));
        assert_eq!(custom.category, 0);
        assert_eq!(custom.cursor, 1);
        custom.on_key(press(KeyCode::Char('s')));
        assert_eq!(custom.category, 1);
        custom.on_key(press(KeyCode::Char('s')));
        assert_eq!(custom.category, 2);
        custom.on_key(press(KeyCode::Char('w')));
        assert_eq!(custom.category, 1);
    }

    #[test]
    fn tab_and_backtab_wrap_categories_without_moving_focus() {
        let mut app = panel_app("focus-tab", "catppuccin-mocha");
        let count = app.categories().len();
        assert!(count >= 3);

        // Saat temuan fokus: Tab mengganti kategori dengan wrap tanpa memindahkan fokus.
        for expected in 1..count {
            app.on_key(press(KeyCode::Tab));
            assert_eq!(app.category, expected);
        }
        app.on_key(press(KeyCode::Tab));
        assert_eq!(app.category, 0);

        // Fokus harus tetap di temuan.
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 1);

        // Shift+Tab (BackTab) wrap ke kategori terakhir tanpa memindahkan fokus.
        app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(app.category, count - 1);
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, count - 1);
        assert_eq!(app.cursor, 1);

        // Saat kategori fokus: Tab dan BackTab juga wrap tanpa memindahkan fokus keluar dari kategori.
        app.on_key(press(KeyCode::Left));
        app.on_key(press(KeyCode::Tab));
        assert_eq!(app.category, 0);
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, 1);

        app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(app.category, 0);
        app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(app.category, count - 1);
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.category, count - 2);
    }

    #[test]
    fn space_does_nothing_while_categories_are_focused() {
        let mut app = panel_app("focus-space", "catppuccin-mocha");
        assert!(app.selected.is_empty());

        // Fokuskan kategori, lalu tekan Spasi: tidak boleh memilih item apa pun.
        app.on_key(press(KeyCode::Left));
        app.on_key(press(KeyCode::Char(' ')));
        assert!(app.selected.is_empty());
        assert_eq!(app.category, 0);
        assert_eq!(app.cursor, 0);
        assert!(matches!(app.mode, Mode::List));

        // Fokuskan temuan, lalu tekan Spasi: item terpilih seperti biasa.
        app.on_key(press(KeyCode::Right));
        let first_id = app.current().unwrap().rule.id.clone();
        app.on_key(press(KeyCode::Char(' ')));
        assert!(app.selected.contains(&first_id));
        assert_eq!(app.selected.len(), 1);

        // Fokuskan kategori lagi, lalu tekan Spasi: tidak boleh membatalkan pilihan.
        app.on_key(press(KeyCode::Left));
        app.on_key(press(KeyCode::Char(' ')));
        assert!(app.selected.contains(&first_id));
        assert_eq!(app.selected.len(), 1);

        // Pindah kategori sambil tetap fokus di kategori, lalu tekan Spasi: tetap tidak mengubah pilihan.
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, 1);
        app.on_key(press(KeyCode::Char(' ')));
        assert!(app.selected.contains(&first_id));
        assert_eq!(app.selected.len(), 1);
        assert!(matches!(app.mode, Mode::List));
    }

    #[test]
    fn focused_and_unfocused_panel_borders_and_highlights_across_all_theme_presets() {
        for preset in ["catppuccin-mocha", "gruvbox", "terminal"] {
            let mut app = panel_app(&format!("focus-render-{preset}"), preset);

            // 1. Awal: panel temuan fokus, sidebar tidak fokus.
            let (buf_findings, areas_findings) = render_frame(&app);
            assert_eq!(areas_findings.list_offset, 0);

            let side_unfocused_corner = panel_corner(&buf_findings, areas_findings.sidebar);
            let list_focused_corner = panel_corner(&buf_findings, areas_findings.list);
            assert_ne!(
                list_focused_corner, side_unfocused_corner,
                "preset {preset}: border panel temuan (fokus) harus berbeda dari kategori (tidak fokus)"
            );

            let side_y0 = areas_findings.sidebar.y + 1;
            let list_y0 = areas_findings.list.y + 1;
            let side_row0_unfocused_selected_cells = row_visible_cells(&buf_findings, areas_findings.sidebar, side_y0);
            let side_row0_unfocused_selected_styles =
                row_visible_styles(&buf_findings, areas_findings.sidebar, side_y0);
            let list_row0_focused_selected_styles = row_visible_styles(&buf_findings, areas_findings.list, list_y0);

            // Pindah kategori dengan Tab (sidebar tetap tidak fokus) untuk membandingkan baris 0 saat tidak disorot.
            app.on_key(press(KeyCode::Tab));
            assert_eq!(app.category, 1);
            let (buf_side_other, areas_side_other) = render_frame(&app);
            let side_row0_unfocused_normal_cells = row_visible_cells(
                &buf_side_other,
                areas_side_other.sidebar,
                areas_side_other.sidebar.y + 1,
            );
            assert_ne!(
                side_row0_unfocused_selected_cells, side_row0_unfocused_normal_cells,
                "preset {preset}: baris kategori yang disorot saat tidak fokus tetap harus ditandai"
            );

            // Kembalikan ke kategori 0.
            app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
            assert_eq!(app.category, 0);

            // 2. Tekan Left: panel kategori fokus, temuan tidak fokus.
            app.on_key(press(KeyCode::Left));
            let (buf_cats, areas_cats) = render_frame(&app);
            assert_eq!(areas_cats.list_offset, 0);

            let side_focused_corner = panel_corner(&buf_cats, areas_cats.sidebar);
            let list_unfocused_corner = panel_corner(&buf_cats, areas_cats.list);
            assert_ne!(
                side_focused_corner, list_unfocused_corner,
                "preset {preset}: border panel kategori (fokus) harus berbeda dari temuan (tidak fokus)"
            );
            assert_ne!(
                side_focused_corner, side_unfocused_corner,
                "preset {preset}: border panel kategori harus berubah saat mendapat fokus"
            );
            assert_ne!(
                list_focused_corner, list_unfocused_corner,
                "preset {preset}: border panel temuan harus berubah saat kehilangan fokus"
            );
            assert_eq!(
                side_focused_corner, list_focused_corner,
                "preset {preset}: gaya border panel fokus harus mengikuti fokus"
            );
            assert_eq!(
                side_unfocused_corner, list_unfocused_corner,
                "preset {preset}: gaya border panel tidak fokus harus konsisten"
            );

            let side_row0_focused_selected_styles =
                row_visible_styles(&buf_cats, areas_cats.sidebar, areas_cats.sidebar.y + 1);
            assert_ne!(
                side_row0_focused_selected_styles, side_row0_unfocused_selected_styles,
                "preset {preset}: baris kategori yang disorot harus bergaya berbeda saat fokus vs tidak fokus"
            );

            let list_row0_unfocused_selected_cells =
                row_visible_cells(&buf_cats, areas_cats.list, areas_cats.list.y + 1);
            let list_row0_unfocused_selected_styles =
                row_visible_styles(&buf_cats, areas_cats.list, areas_cats.list.y + 1);
            assert_ne!(
                list_row0_focused_selected_styles, list_row0_unfocused_selected_styles,
                "preset {preset}: baris temuan yang disorot harus bergaya berbeda saat fokus vs tidak fokus"
            );

            // Geser cursor temuan ke 1 lalu fokuskan kategori lagi untuk membandingkan baris 0 saat tidak disorot.
            app.on_key(press(KeyCode::Right));
            app.on_key(press(KeyCode::Down));
            assert_eq!(app.cursor, 1);
            app.on_key(press(KeyCode::Left));
            let (buf_list_other, areas_list_other) = render_frame(&app);
            assert_eq!(areas_list_other.list_offset, 0);
            let list_row0_unfocused_normal_cells =
                row_visible_cells(&buf_list_other, areas_list_other.list, areas_list_other.list.y + 1);
            assert_ne!(
                list_row0_unfocused_selected_cells, list_row0_unfocused_normal_cells,
                "preset {preset}: baris temuan yang disorot saat tidak fokus tetap harus ditandai"
            );

            // 3. Tekan Right: fokus kembali ke panel temuan dan border mengikuti.
            app.on_key(press(KeyCode::Right));
            let (buf_back, areas_back) = render_frame(&app);
            assert_eq!(
                panel_corner(&buf_back, areas_back.sidebar),
                side_unfocused_corner,
                "preset {preset}: border kategori harus kembali tidak fokus setelah Right"
            );
            assert_eq!(
                panel_corner(&buf_back, areas_back.list),
                list_focused_corner,
                "preset {preset}: border temuan harus kembali fokus setelah Right"
            );
        }
    }

    #[test]
    fn footer_help_mentions_left_right_focus_keys() {
        let app = panel_app("focus-footer", "catppuccin-mocha");
        let (buf, areas) = render_frame(&app);
        let footer = (areas.sidebar.bottom()..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(footer.contains("←/→"), "footer bantuan harus menyebut ←/→:\n{footer}");
    }

    #[test]
    fn footer_labels_ask_shortcut_as_ai_chat() {
        let mut app = panel_app("footer-ai-chat", "catppuccin-mocha");
        app.cfg = Config::default();
        app.cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();

        let (default_buf, default_areas) = render_frame(&app);
        let default_rect = footer_rect(&default_buf, &default_areas);
        let default_footer = rect_text(&default_buf, default_rect);
        assert!(
            default_footer.contains("Shift+?  Chat with AI"),
            "footer dengan konfigurasi bawaan harus memuat 'Shift+?  Chat with AI':\n{default_footer}"
        );
        assert!(
            !default_footer.contains("Shift+?:"),
            "footer dengan konfigurasi bawaan tidak boleh memakai titik dua setelah tombol:\n{default_footer}"
        );
        assert!(
            !default_footer.contains("Help"),
            "footer dengan konfigurasi bawaan tidak boleh memuat 'Help':\n{default_footer}"
        );
        assert_key_hint_pairs(
            &default_buf,
            default_rect,
            &[("Shift+?", "Chat with AI")],
            false,
            "footer bawaan",
        );

        app.cfg.keys.ask = 'h';

        let (custom_buf, custom_areas) = render_frame(&app);
        let custom_rect = footer_rect(&custom_buf, &custom_areas);
        let custom_footer = rect_text(&custom_buf, custom_rect);
        assert!(
            custom_footer.contains("h  Chat with AI"),
            "footer dengan cfg.keys.ask='h' harus memuat 'h  Chat with AI':\n{custom_footer}"
        );
        assert!(
            !custom_footer.contains("h:"),
            "footer dengan cfg.keys.ask='h' tidak boleh memakai titik dua setelah tombol:\n{custom_footer}"
        );
        assert!(
            !custom_footer.contains("Help"),
            "footer dengan cfg.keys.ask='h' tidak boleh memuat 'Help':\n{custom_footer}"
        );
        assert_key_hint_pairs(
            &custom_buf,
            custom_rect,
            &[("h", "Chat with AI")],
            false,
            "footer kustom ask='h'",
        );
    }

    const THEME_CASES: [(&str, Option<&str>, bool); 4] = [
        ("catppuccin-mocha", None, false),
        ("gruvbox", None, false),
        ("terminal", None, false),
        ("catppuccin-mocha", Some("#101040"), true),
    ];

    const DEFAULT_FOOTER_PAIRS: [(&str, &str); 12] = [
        ("↑/↓ (k/j)", "Move in active panel"),
        ("←/→", "Switch panel (categories/findings)"),
        ("Enter", "Open"),
        ("Space", "Select"),
        ("Ctrl+A", "Select all safe"),
        ("Ctrl+C", "Clean"),
        ("Ctrl+D", "Disable dry-run"),
        ("Shift+?", "Chat with AI"),
        ("Shift+←/→", "Scroll names"),
        ("Tab", "Categories"),
        ("Ctrl+R", "Rescan"),
        ("Ctrl+Q", "Quit"),
    ];

    const CHAT_PAIRS: [(&str, &str); 4] = [
        ("Enter", "Send"),
        ("↑/↓", "Scroll"),
        ("Esc", "Close"),
        ("Ctrl+Delete", "Clear"),
    ];

    const HORIZONTAL_BORDER_GLYPHS: [&str; 14] = ["─", "━", "╭", "╮", "╰", "╯", "┌", "┐", "└", "┘", "┏", "┓", "┗", "┛"];

    #[derive(Clone, Copy, Debug)]
    struct PairSpan {
        y: u16,
        start: u16,
        end: u16,
    }

    fn render_frame_sized(app: &App, width: u16, height: u16) -> (ratatui::buffer::Buffer, crate::ui::Areas) {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut areas = None;
        terminal
            .draw(|f| {
                areas = Some(crate::ui::draw(f, app));
            })
            .unwrap();
        (terminal.backend().buffer().clone(), areas.unwrap())
    }

    fn footer_rect(buf: &ratatui::buffer::Buffer, areas: &crate::ui::Areas) -> ratatui::layout::Rect {
        let y = areas.sidebar.bottom();
        ratatui::layout::Rect {
            x: 0,
            y,
            width: buf.area.width,
            height: buf.area.height.saturating_sub(y),
        }
    }

    fn rect_text(buf: &ratatui::buffer::Buffer, rect: ratatui::layout::Rect) -> String {
        (rect.y..rect.bottom())
            .map(|y| (rect.x..rect.right()).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn cell_fg(cell: &ratatui::buffer::Cell) -> ratatui::style::Color {
        cell.style().fg.unwrap_or(ratatui::style::Color::Reset)
    }

    fn cell_bg(cell: &ratatui::buffer::Cell) -> ratatui::style::Color {
        cell.style().bg.unwrap_or(ratatui::style::Color::Reset)
    }

    fn cell_mod(cell: &ratatui::buffer::Cell) -> ratatui::style::Modifier {
        cell.style().add_modifier
    }

    fn is_highlighted(cell: &ratatui::buffer::Cell) -> bool {
        cell_bg(cell) != ratatui::style::Color::Reset || cell_mod(cell).contains(ratatui::style::Modifier::REVERSED)
    }

    fn row_matches_at(buf: &ratatui::buffer::Buffer, y: u16, x0: u16, limit_x: u16, text: &str) -> Option<u16> {
        let mut x = x0;
        for ch in text.chars() {
            if x >= limit_x {
                return None;
            }
            let mut enc = [0u8; 4];
            let expected: &str = ch.encode_utf8(&mut enc);
            if buf[(x, y)].symbol() != expected {
                return None;
            }
            x += 1;
        }
        Some(x)
    }

    fn assert_chip_cells(
        buf: &ratatui::buffer::Buffer,
        rect: ratatui::layout::Rect,
        y: u16,
        x_chip: u16,
        key: &str,
        require_fg_ne_bg: bool,
        context: &str,
    ) -> u16 {
        use ratatui::style::{Color, Modifier};

        if x_chip > rect.x {
            assert!(
                !is_highlighted(&buf[(x_chip - 1, y)]),
                "{context}: chip '{key}' hanya boleh punya 1 spasi padding di kiri (sel sebelum x={x_chip} juga tersorot)\n{}",
                rect_text(buf, rect)
            );
        }

        let lead = &buf[(x_chip, y)];
        assert_eq!(
            lead.symbol(),
            " ",
            "{context}: chip '{key}' harus diawali 1 spasi padding"
        );
        assert!(
            is_highlighted(lead),
            "{context}: spasi padding kiri chip '{key}' harus tersorot (bg != Reset atau REVERSED), dapat {:?}",
            lead.style()
        );

        let x_key = x_chip + 1;
        let x_trail = row_matches_at(buf, y, x_key, rect.right(), key)
            .unwrap_or_else(|| panic!("{context}: teks tombol '{key}' tidak cocok di baris {y} x={x_key}"));
        for x in x_key..x_trail {
            let cell = &buf[(x, y)];
            let fg = cell_fg(cell);
            let bg = cell_bg(cell);
            let mods = cell_mod(cell);
            assert!(
                is_highlighted(cell),
                "{context}: sel tombol '{key}' ('{}' di x={x}) harus tersorot (bg != Reset atau REVERSED), dapat {:?}",
                cell.symbol(),
                cell.style()
            );
            assert!(
                mods.contains(Modifier::BOLD),
                "{context}: sel tombol '{key}' ('{}' di x={x}) harus BOLD, dapat {:?}",
                cell.symbol(),
                cell.style()
            );
            if require_fg_ne_bg || !mods.contains(Modifier::REVERSED) || fg != Color::Reset || bg != Color::Reset {
                assert_ne!(
                    fg,
                    bg,
                    "{context}: chip '{key}' ('{}' di x={x}) harus memiliki fg != bg, dapat fg={fg:?} bg={bg:?}",
                    cell.symbol()
                );
            }
        }

        assert!(
            x_trail < rect.right(),
            "{context}: chip '{key}' terpotong sebelum spasi padding kanan\n{}",
            rect_text(buf, rect)
        );
        let trail = &buf[(x_trail, y)];
        assert_eq!(
            trail.symbol(),
            " ",
            "{context}: chip '{key}' harus diakhiri 1 spasi padding"
        );
        assert!(
            is_highlighted(trail),
            "{context}: spasi padding kanan chip '{key}' harus tersorot (bg != Reset atau REVERSED), dapat {:?}",
            trail.style()
        );

        x_trail + 1
    }

    fn assert_label_cells(buf: &ratatui::buffer::Buffer, y: u16, x_start: u16, x_end: u16, label: &str, context: &str) {
        use ratatui::style::{Color, Modifier};

        for x in x_start..x_end {
            let cell = &buf[(x, y)];
            let fg = cell_fg(cell);
            let bg = cell_bg(cell);
            let mods = cell_mod(cell);
            assert_eq!(
                fg,
                Color::Reset,
                "{context}: sel label '{label}' ('{}' di x={x}) harus punya fg == Color::Reset, dapat {:?}",
                cell.symbol(),
                cell.style()
            );
            assert_eq!(
                bg,
                Color::Reset,
                "{context}: sel label '{label}' ('{}' di x={x}) harus punya bg == Color::Reset, dapat {:?}",
                cell.symbol(),
                cell.style()
            );
            assert!(
                !mods.contains(Modifier::DIM),
                "{context}: sel label '{label}' ('{}' di x={x}) tidak boleh DIM, dapat {:?}",
                cell.symbol(),
                cell.style()
            );
            assert!(
                !mods.contains(Modifier::REVERSED),
                "{context}: sel label '{label}' ('{}' di x={x}) tidak boleh REVERSED, dapat {:?}",
                cell.symbol(),
                cell.style()
            );
        }
    }

    fn assert_key_hint_pairs(
        buf: &ratatui::buffer::Buffer,
        rect: ratatui::layout::Rect,
        pairs: &[(&str, &str)],
        require_fg_ne_bg: bool,
        context: &str,
    ) -> Vec<PairSpan> {
        let plain = rect_text(buf, rect);
        let mut found = Vec::with_capacity(pairs.len());

        for &(key, label) in pairs {
            assert!(
                !plain.contains(&format!("{key}:")),
                "{context}: key hint '{key}' tidak boleh memakai titik dua ('{key}:'):\n{plain}"
            );

            let mut matched = None;
            'search: for y in rect.y..rect.bottom() {
                for x_chip in rect.x..rect.right() {
                    if buf[(x_chip, y)].symbol() != " " {
                        continue;
                    }
                    let Some(x_trail) = row_matches_at(buf, y, x_chip + 1, rect.right(), key) else {
                        continue;
                    };
                    let Some(x_label) = row_matches_at(buf, y, x_trail, rect.right(), "  ") else {
                        continue;
                    };
                    let Some(x_end) = row_matches_at(buf, y, x_label, rect.right(), label) else {
                        continue;
                    };
                    matched = Some((y, x_chip, x_trail, x_label, x_end));
                    break 'search;
                }
            }

            let (y, x_chip, x_trail, x_label, x_end) = matched.unwrap_or_else(|| {
                panic!(
                    "{context}: pasangan ' {key}  {label}' tidak ditemukan utuh dalam satu baris (terpotong/terbelah/format salah):\n{plain}"
                )
            });

            let x_gap = assert_chip_cells(buf, rect, y, x_chip, key, require_fg_ne_bg, context);
            assert_eq!(x_gap, x_trail + 1);
            assert_eq!(x_gap + 1, x_label);

            let gap = &buf[(x_gap, y)];
            assert_eq!(
                gap.symbol(),
                " ",
                "{context}: harus ada 1 spasi pemisah antara chip '{key}' dan label '{label}'"
            );
            assert!(
                !is_highlighted(gap),
                "{context}: spasi pemisah antara chip '{key}' dan label '{label}' tidak boleh tersorot, dapat {:?}",
                gap.style()
            );

            assert_label_cells(buf, y, x_label, x_end, label, context);

            found.push(PairSpan {
                y,
                start: x_chip,
                end: x_end,
            });
        }

        let mut sorted = found.clone();
        sorted.sort_by_key(|span| (span.y, span.start));
        for win in sorted.windows(2) {
            let (prev, next) = (win[0], win[1]);
            if prev.y == next.y {
                assert!(
                    next.start >= prev.end + 2,
                    "{context}: pasangan key hint pada baris {} harus dipisahkan minimal 2 sel tanpa sorotan (jarak {}):\n{plain}",
                    prev.y,
                    next.start.saturating_sub(prev.end)
                );
                for x in prev.end..next.start {
                    assert!(
                        !is_highlighted(&buf[(x, prev.y)]),
                        "{context}: sel pemisah antar pasangan key hint di ({x}, {}) tidak boleh tersorot, dapat {:?}:\n{plain}",
                        prev.y,
                        buf[(x, prev.y)].style()
                    );
                }
            }
        }

        found
    }

    fn find_box_inner(buf: &ratatui::buffer::Buffer, title: &str) -> ratatui::layout::Rect {
        let top_lefts = ["╭", "┌", "┏"];
        let top_rights = ["╮", "┐", "┓"];
        let bot_lefts = ["╰", "└", "┗"];
        let bot_rights = ["╯", "┘", "┛"];

        for y in 0..buf.area.height {
            let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            if let Some(byte_pos) = row.find(title) {
                let title_x = row[..byte_pos].chars().count() as u16;
                let left_x = (0..=title_x).rev().find(|&x| top_lefts.contains(&buf[(x, y)].symbol()));
                let right_x = (title_x..buf.area.width).find(|&x| top_rights.contains(&buf[(x, y)].symbol()));
                if let (Some(lx), Some(rx)) = (left_x, right_x) {
                    if let Some(by) = ((y + 1)..buf.area.height).find(|&yy| {
                        bot_lefts.contains(&buf[(lx, yy)].symbol()) && bot_rights.contains(&buf[(rx, yy)].symbol())
                    }) {
                        return ratatui::layout::Rect {
                            x: lx + 1,
                            y: y + 1,
                            width: rx - lx - 1,
                            height: by - y - 1,
                        };
                    }
                }
            }
        }
        panic!(
            "kotak dengan judul '{title}' tidak ditemukan:\n{}",
            rect_text(buf, buf.area)
        );
    }

    fn find_chat_bounds(buf: &ratatui::buffer::Buffer) -> (u16, u16, u16) {
        let top_lefts = ["╭", "┌", "┏"];
        let top_rights = ["╮", "┐", "┓"];
        for y in 0..buf.area.height {
            let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            if let Some(byte_pos) = row.find("Claude chat") {
                let title_x = row[..byte_pos].chars().count() as u16;
                let left_x = (0..=title_x).rev().find(|&x| top_lefts.contains(&buf[(x, y)].symbol()));
                let right_x = (title_x..buf.area.width).find(|&x| top_rights.contains(&buf[(x, y)].symbol()));
                if let (Some(lx), Some(rx)) = (left_x, right_x) {
                    return (y, lx, rx);
                }
            }
        }
        panic!(
            "jendela chat dengan judul 'Claude chat' tidak ditemukan:\n{}",
            rect_text(buf, buf.area)
        );
    }

    fn confirm_popup_app(name: &str, dry_run: bool) -> App {
        let home = fake_home(name);
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        cfg.dry_run = dry_run;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let clean_key = cfg.keys.clean;
        let mut app = closed_app(cfg, home.clone());
        while app.scanning.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }

        let brew = home.join("Library/Caches/Homebrew");
        fs::create_dir_all(&brew).unwrap();
        for i in 0..30 {
            fs::write(brew.join(format!("entri-{i:02}")), b"cache").unwrap();
        }

        let rule = Rule {
            id: "uji-brew".into(),
            category: "Packages".into(),
            name: "Cache Homebrew".into(),
            path: "Library/Caches/Homebrew".into(),
            level: Level::Aman,
            note: String::new(),
            busy: None,
        };
        let item = scan::scan_rule(&home, rule).unwrap();
        let id = item.rule.id.clone();
        app.items = vec![item];
        app.selected.clear();
        app.selected.insert(id);

        app.on_key(KeyEvent::new(KeyCode::Char(clean_key), KeyModifiers::CONTROL));
        assert!(
            matches!(app.mode, Mode::Confirm { .. }),
            "Ctrl+clean harus membuka popup konfirmasi"
        );
        wait_confirm(&mut app);
        app
    }

    fn chat_popup_app(name: &str) -> App {
        let home = fake_home(name);
        let mut cfg = Config::default();
        cfg.ai.enabled = true;
        cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let mut app = closed_app(cfg, home.clone());
        while app.scanning.is_some() || app.checking.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        app.items = vec![make_item(&home, "paket-1", "Packages", "Cache Paket", 600_000)];
        app.on_key(press(KeyCode::Char('?')));
        while app.checking.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(app.mode, Mode::Ask { .. }), "'?' harus membuka jendela chat");
        app
    }

    fn assert_report_hint(
        buf: &ratatui::buffer::Buffer,
        inner: ratatui::layout::Rect,
        require_fg_ne_bg: bool,
        context: &str,
    ) {
        let plain = rect_text(buf, inner);
        let mut found = None;
        'search: for y in inner.y..inner.bottom() {
            for x_tekan in inner.x..inner.right() {
                if let Some(x_after_tekan) = row_matches_at(buf, y, x_tekan, inner.right(), "Press") {
                    found = Some((y, x_tekan, x_after_tekan));
                    break 'search;
                }
            }
        }
        let (y, x_tekan, x_after_tekan) =
            found.unwrap_or_else(|| panic!("{context}: teks 'Press' tidak ditemukan di popup hasil:\n{plain}"));

        assert_label_cells(buf, y, x_tekan, x_after_tekan, "Press", context);

        let x_chip = if x_after_tekan < inner.right()
            && buf[(x_after_tekan, y)].symbol() == " "
            && is_highlighted(&buf[(x_after_tekan, y)])
        {
            x_after_tekan
        } else if x_after_tekan + 1 < inner.right()
            && buf[(x_after_tekan, y)].symbol() == " "
            && !is_highlighted(&buf[(x_after_tekan, y)])
        {
            x_after_tekan + 1
        } else {
            panic!("{context}: setelah 'Press' harus langsung diikuti chip ' any key ' pada baris yang sama:\n{plain}");
        };

        let x_after_chip = assert_chip_cells(buf, inner, y, x_chip, "any key", require_fg_ne_bg, context);
        if x_after_chip < inner.right() {
            assert!(
                !is_highlighted(&buf[(x_after_chip, y)]),
                "{context}: chip 'any key' hanya boleh punya 1 spasi padding di kanan:\n{plain}"
            );
        }
    }

    #[test]
    fn footer_key_hints_render_as_styled_chips_across_widths_and_themes() {
        let mut app = panel_app("chips-footer", "catppuccin-mocha");
        app.cfg = Config::default();
        app.cfg.ai.enabled = false;
        app.cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();

        for (preset, accent, require_fg_ne_bg) in THEME_CASES {
            app.cfg.theme.preset = preset.into();
            app.cfg.theme.accent = accent.map(String::from);

            for width in [100u16, 44u16] {
                let (buf, areas) = render_frame_sized(&app, width, 30);
                let rect = footer_rect(&buf, &areas);
                let ctx = format!("footer preset={preset} accent={accent:?} width={width}");
                assert_key_hint_pairs(&buf, rect, &DEFAULT_FOOTER_PAIRS, require_fg_ne_bg, &ctx);
            }
        }
    }

    #[test]
    fn confirm_popup_key_hints_render_as_styled_chips_for_dry_run_and_real_mode_across_widths_and_themes() {
        // Hanya merender Mode::Confirm (tidak pernah menekan 'y' saat dry_run = false).
        for (dry_run, expected_sentence, y_label, old_y_text) in [
            (true, "DRY-RUN: nothing will be moved.", "simulate", "y = simulate"),
            (
                false,
                "Folder contents below will be moved to Trash.",
                "proceed",
                "y = proceed",
            ),
        ] {
            let mut app = confirm_popup_app(
                if dry_run {
                    "chips-confirm-dry"
                } else {
                    "chips-confirm-real"
                },
                dry_run,
            );

            for (preset, accent, require_fg_ne_bg) in THEME_CASES {
                app.cfg.theme.preset = preset.into();
                app.cfg.theme.accent = accent.map(String::from);

                for width in [100u16, 44u16] {
                    let (buf, _) = render_frame_sized(&app, width, 30);
                    let inner = find_box_inner(&buf, "confirm");
                    let full_inner = rect_text(&buf, inner);
                    let ctx = format!("confirm dry_run={dry_run} preset={preset} accent={accent:?} width={width}");

                    assert!(
                        !full_inner.contains(old_y_text)
                            && !full_inner.contains("other key = cancel")
                            && !full_inner.contains("↑/↓, PgUp/PgDn: scroll"),
                        "{ctx}: popup konfirmasi tidak boleh memakai format lama:\n{full_inner}"
                    );

                    let first_target_y = (inner.y..inner.bottom())
                        .find(|&y| {
                            let row: String = (inner.x..inner.right()).map(|x| buf[(x, y)].symbol()).collect();
                            row.contains("Cache Homebrew")
                        })
                        .unwrap_or_else(|| {
                            panic!("{ctx}: daftar target 'Cache Homebrew' tidak ditemukan:\n{full_inner}")
                        });

                    let top_rect = ratatui::layout::Rect {
                        x: inner.x,
                        y: inner.y,
                        width: inner.width,
                        height: first_target_y - inner.y,
                    };
                    let top_spans = assert_key_hint_pairs(
                        &buf,
                        top_rect,
                        &[("y", y_label), ("other key", "cancel")],
                        require_fg_ne_bg,
                        &format!("{ctx} (atas)"),
                    );
                    assert!(
                        (top_spans[0].y, top_spans[0].start) < (top_spans[1].y, top_spans[1].start),
                        "{ctx}: pasangan 'y  {y_label}' harus muncul sebelum 'other key  cancel':\n{full_inner}"
                    );

                    let mut before_hints = String::new();
                    for y in top_rect.y..=top_spans[0].y {
                        let row_end = if y == top_spans[0].y {
                            top_spans[0].start
                        } else {
                            top_rect.right()
                        };
                        for x in top_rect.x..row_end {
                            before_hints.push_str(buf[(x, y)].symbol());
                        }
                        before_hints.push(' ');
                    }
                    let normalized_before = before_hints.split_whitespace().collect::<Vec<_>>().join(" ");
                    assert!(
                        normalized_before.contains(expected_sentence),
                        "{ctx}: kalimat '{expected_sentence}' harus tetap muncul sebelum key hints, dapat '{normalized_before}':\n{full_inner}"
                    );

                    let bottom_rect = ratatui::layout::Rect {
                        x: inner.x,
                        y: first_target_y + 1,
                        width: inner.width,
                        height: inner.bottom().saturating_sub(first_target_y + 1),
                    };
                    let bot_spans = assert_key_hint_pairs(
                        &buf,
                        bottom_rect,
                        &[("↑/↓", "scroll"), ("PgUp/PgDn", "scroll")],
                        require_fg_ne_bg,
                        &format!("{ctx} (bawah)"),
                    );
                    assert!(
                        (bot_spans[0].y, bot_spans[0].start) < (bot_spans[1].y, bot_spans[1].start),
                        "{ctx}: pasangan '↑/↓  scroll' harus muncul sebelum 'PgUp/PgDn  scroll':\n{full_inner}"
                    );
                    assert!(
                        bot_spans[1].y >= inner.bottom().saturating_sub(3),
                        "{ctx}: petunjuk gulir harus berada di bagian bawah popup konfirmasi:\n{full_inner}"
                    );
                }
            }
        }
    }

    #[test]
    fn report_popup_key_hint_renders_tekan_followed_by_styled_chip_across_widths_and_themes() {
        let mut app = confirm_popup_app("chips-report", true);
        assert!(app.dry_run, "harus dry_run agar tidak pernah menghapus sungguhan");
        app.on_key(press(KeyCode::Char('y')));
        assert!(
            matches!(app.mode, Mode::Report(_)),
            "menekan 'y' saat dry-run harus membuka popup hasil"
        );

        for (preset, accent, require_fg_ne_bg) in THEME_CASES {
            app.cfg.theme.preset = preset.into();
            app.cfg.theme.accent = accent.map(String::from);

            for width in [100u16, 44u16] {
                let (buf, _) = render_frame_sized(&app, width, 30);
                let inner = find_box_inner(&buf, "Simulation (dry-run)");
                let ctx = format!("report preset={preset} accent={accent:?} width={width}");
                assert_report_hint(&buf, inner, require_fg_ne_bg, &ctx);
            }
        }
    }

    #[test]
    fn chat_window_key_hints_render_as_content_chips_fully_visible_at_width_60_and_across_themes() {
        let mut app = chat_popup_app("chips-chat");

        for (preset, accent, require_fg_ne_bg) in THEME_CASES {
            app.cfg.theme.preset = preset.into();
            app.cfg.theme.accent = accent.map(String::from);

            for width in [100u16, 60u16, 44u16] {
                let (buf, _) = render_frame_sized(&app, width, 30);
                let (top_y, left_x, right_x) = find_chat_bounds(&buf);
                let chat_rect = ratatui::layout::Rect {
                    x: left_x,
                    y: top_y,
                    width: right_x - left_x + 1,
                    height: buf.area.height.saturating_sub(top_y),
                };
                let ctx = format!("chat preset={preset} accent={accent:?} width={width}");
                let spans = assert_key_hint_pairs(&buf, chat_rect, &CHAT_PAIRS, require_fg_ne_bg, &ctx);

                for (idx, span) in spans.iter().enumerate() {
                    let (key, label) = CHAT_PAIRS[idx];
                    for x in left_x..=right_x {
                        let sym = buf[(x, span.y)].symbol();
                        assert!(
                            !HORIZONTAL_BORDER_GLYPHS.contains(&sym),
                            "{ctx}: pasangan '{key}  {label}' harus dirender sebagai baris konten normal, bukan di judul border (ditemukan '{sym}' di baris {}):\n{}",
                            span.y,
                            rect_text(&buf, chat_rect)
                        );
                    }
                }
            }
        }
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn type_str(app: &mut App, text: &str) {
        for ch in text.chars() {
            app.on_key(press(KeyCode::Char(ch)));
        }
    }

    fn chat_panel_app(name: &str) -> App {
        let mut app = panel_app(name, "catppuccin-mocha");
        app.cfg.ai.enabled = true;
        app.cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        app.check_claude();
        while app.checking.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        app
    }

    fn open_chat_at(app: &mut App, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let _ = render_frame_sized(app, width, height);
        app.on_key(press(KeyCode::Char('?')));
        while app.checking.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        render_frame_sized(app, width, height).0
    }

    fn find_box_outer(buf: &ratatui::buffer::Buffer, title: &str) -> Option<ratatui::layout::Rect> {
        let top_lefts = ["╭", "┌", "┏"];
        let top_rights = ["╮", "┐", "┓"];
        let bot_lefts = ["╰", "└", "┗"];
        let bot_rights = ["╯", "┘", "┛"];

        for y in 0..buf.area.height {
            let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            if let Some(byte_pos) = row.find(title) {
                let title_x = row[..byte_pos].chars().count() as u16;
                let left_x = (0..=title_x).rev().find(|&x| top_lefts.contains(&buf[(x, y)].symbol()));
                let right_x = (title_x..buf.area.width).find(|&x| top_rights.contains(&buf[(x, y)].symbol()));
                if let (Some(lx), Some(rx)) = (left_x, right_x) {
                    if let Some(by) = ((y + 1)..buf.area.height).find(|&yy| {
                        bot_lefts.contains(&buf[(lx, yy)].symbol()) && bot_rights.contains(&buf[(rx, yy)].symbol())
                    }) {
                        return Some(ratatui::layout::Rect {
                            x: lx,
                            y,
                            width: rx - lx + 1,
                            height: by - y + 1,
                        });
                    }
                }
            }
        }
        None
    }

    fn find_text_row(buf: &ratatui::buffer::Buffer, rect: ratatui::layout::Rect, needle: &str) -> Option<u16> {
        (rect.y..rect.bottom()).find(|&y| {
            let row: String = (rect.x..rect.right()).map(|x| buf[(x, y)].symbol()).collect();
            row.contains(needle)
        })
    }

    fn assert_tab_hint_chip(buf: &ratatui::buffer::Buffer, rect: ratatui::layout::Rect, context: &str) {
        let plain = rect_text(buf, rect);
        for y in rect.y..rect.bottom() {
            for x_chip in rect.x..rect.right() {
                if buf[(x_chip, y)].symbol() != " " || !is_highlighted(&buf[(x_chip, y)]) {
                    continue;
                }
                let Some(x_trail) = row_matches_at(buf, y, x_chip + 1, rect.right(), "Tab") else {
                    continue;
                };
                let Some(x_label) = row_matches_at(buf, y, x_trail, rect.right(), "  ") else {
                    continue;
                };
                let x_gap = assert_chip_cells(buf, rect, y, x_chip, "Tab", false, context);
                assert_eq!(x_gap, x_trail + 1);
                assert_eq!(x_gap + 1, x_label);
                assert!(
                    !is_highlighted(&buf[(x_gap, y)]),
                    "{context}: spasi pemisah setelah chip 'Tab' tidak boleh tersorot"
                );
                let mut x_end = x_label;
                while x_end < rect.right() {
                    let sym = buf[(x_end, y)].symbol();
                    if is_highlighted(&buf[(x_end, y)])
                        || HORIZONTAL_BORDER_GLYPHS.contains(&sym)
                        || matches!(sym, "│" | "┃")
                        || (sym == " " && x_end + 1 < rect.right() && buf[(x_end + 1, y)].symbol() == " ")
                    {
                        break;
                    }
                    x_end += 1;
                }
                while x_end > x_label && buf[(x_end - 1, y)].symbol() == " " {
                    x_end -= 1;
                }
                assert!(
                    x_end > x_label,
                    "{context}: chip 'Tab' harus diikuti label tidak kosong:\n{plain}"
                );
                assert_label_cells(buf, y, x_label, x_end, "Tab", context);
                return;
            }
        }
        panic!("{context}: hint chip 'Tab' diikuti label tidak ditemukan:\n{plain}");
    }

    #[test]
    fn chat_wide_layout_renders_right_side_panel_with_input_hints_and_title() {
        for width in [100u16, 120u16] {
            let mut app = chat_panel_app(&format!("chat-wide-{width}"));
            let _ = open_chat_at(&mut app, width, 30);
            type_str(&mut app, "uji-ketik");
            let buf = render_frame_sized(&app, width, 30).0;
            let ctx = format!("chat wide width={width}");

            let kat = find_box_outer(&buf, "categories").unwrap_or_else(|| {
                panic!(
                    "{ctx}: panel categories harus tetap terlihat:\n{}",
                    rect_text(&buf, buf.area)
                )
            });
            let list = find_box_outer(&buf, "findings").unwrap_or_else(|| {
                panic!(
                    "{ctx}: panel findings harus tetap terlihat:\n{}",
                    rect_text(&buf, buf.area)
                )
            });
            let detail = find_box_outer(&buf, "details").unwrap_or_else(|| {
                panic!(
                    "{ctx}: panel details harus tetap terlihat:\n{}",
                    rect_text(&buf, buf.area)
                )
            });
            let (chat_top, chat_left, chat_right) = find_chat_bounds(&buf);
            let chat_w = chat_right - chat_left + 1;

            assert!(
                find_box_outer(&buf, "Claude chat: Android Cache 1").is_some(),
                "{ctx}: judul chat harus 'Claude chat: Android Cache 1':\n{}",
                rect_text(&buf, buf.area)
            );
            assert!(
                kat.right() <= chat_left && list.right() <= chat_left && detail.right() <= chat_left,
                "{ctx}: categories, findings, dan details harus di kiri panel chat (chat_left={chat_left}):\n{}",
                rect_text(&buf, buf.area)
            );
            assert!(
                chat_right + 2 >= width,
                "{ctx}: panel chat harus berada di sisi kanan (chat_right={chat_right}, width={width})"
            );
            assert!(
                u32::from(chat_w) * 100 >= u32::from(width) * 34 && u32::from(chat_w) * 100 <= u32::from(width) * 41,
                "{ctx}: lebar panel chat ({chat_w}) harus sekitar 35-40% dari {width}"
            );
            assert!(
                rect_text(&buf, kat).contains("All"),
                "{ctx}: isi categories harus terlihat"
            );
            assert!(
                rect_text(&buf, list).contains("Android Cache 1"),
                "{ctx}: isi temuan harus terlihat"
            );
            assert!(
                rect_text(&buf, detail).contains("Catatan untuk Android Cache 1"),
                "{ctx}: isi penjelasan harus terlihat"
            );

            let chat_cols = ratatui::layout::Rect {
                x: chat_left,
                y: chat_top,
                width: chat_w,
                height: buf.area.height - chat_top,
            };
            let input_y = find_text_row(&buf, chat_cols, "uji-ketik").unwrap_or_else(|| {
                panic!(
                    "{ctx}: ketikan 'uji-ketik' harus tampil di kotak input chat:\n{}",
                    rect_text(&buf, chat_cols)
                )
            });
            let below_input = ratatui::layout::Rect {
                x: chat_left,
                y: input_y + 1,
                width: chat_w,
                height: buf.area.height.saturating_sub(input_y + 1),
            };
            let hint_spans = assert_key_hint_pairs(&buf, below_input, &CHAT_PAIRS, false, &ctx);
            let first_hint_y = hint_spans.iter().map(|s| s.y).min().unwrap();
            assert!(
                input_y > chat_top + 3 && input_y > (chat_top + first_hint_y) / 2,
                "{ctx}: kotak input (y={input_y}) harus di bagian bawah panel chat (top={chat_top}, hints={first_hint_y})"
            );

            let hints_bottom = if first_hint_y < kat.bottom() {
                kat.bottom()
            } else {
                buf.area.height
            };
            let chat_hints_rect = ratatui::layout::Rect {
                x: chat_left,
                y: input_y + 1,
                width: chat_w,
                height: hints_bottom.saturating_sub(input_y + 1),
            };
            assert_tab_hint_chip(&buf, chat_hints_rect, &ctx);
        }
    }

    #[test]
    fn chat_narrow_layout_covers_view_and_disables_list_and_tab() {
        for width in [80u16, 99u16] {
            let mut app = chat_panel_app(&format!("chat-narrow-{width}"));
            let buf = open_chat_at(&mut app, width, 30);
            let (_, chat_left, chat_right) = find_chat_bounds(&buf);
            let chat_w = chat_right - chat_left + 1;

            assert!(
                u32::from(chat_w) * 100 >= u32::from(width) * 60 && chat_left < 16,
                "width={width}: chat di layout sempit harus menutupi tampilan (left={chat_left}, w={chat_w})"
            );

            // Tab tidak berbuat apa-apa yang berbahaya dan daftar temuan tidak bisa dipakai.
            app.on_key(press(KeyCode::Tab));
            app.on_key(press(KeyCode::Down));
            app.on_key(press(KeyCode::Char(' ')));
            app.on_key(press(KeyCode::Left));
            app.on_key(press(KeyCode::Down));
            app.on_key(press(KeyCode::Right));
            assert!(!app.quit);
            assert_eq!(
                app.cursor, 0,
                "width={width}: cursor tidak boleh berubah di layout sempit"
            );
            assert_eq!(
                app.category, 0,
                "width={width}: kategori tidak boleh berubah di layout sempit"
            );
            assert!(
                app.selected.is_empty(),
                "width={width}: Spasi tidak boleh memilih item di layout sempit"
            );
            let buf_after = render_frame_sized(&app, width, 30).0;
            assert!(
                rect_text(&buf_after, buf_after.area).contains("Claude chat"),
                "width={width}: chat harus tetap terbuka setelah Tab"
            );

            // Esc menutup chat, dan saat tertutup Tab kembali mengganti kategori.
            app.on_key(press(KeyCode::Esc));
            let buf_closed = render_frame_sized(&app, width, 30).0;
            assert!(
                !rect_text(&buf_closed, buf_closed.area).contains("Claude chat"),
                "width={width}: Esc harus menutup chat"
            );
            app.on_key(press(KeyCode::Tab));
            assert_eq!(app.category, 1);
        }
    }

    #[test]
    fn chat_focused_captures_text_blocks_list_shortcuts_and_allows_quit() {
        let mut app = chat_panel_app("chat-focused-keys");
        let (a, c, d, r, q) = (
            app.cfg.keys.select_safe,
            app.cfg.keys.clean,
            app.cfg.keys.dry_run,
            app.cfg.keys.rescan,
            app.cfg.keys.quit,
        );
        app.selected.insert("android-2".into());
        let before_selected = app.selected.clone();
        assert!(app.dry_run);

        let _ = open_chat_at(&mut app, 120, 30);
        type_str(&mut app, "jk ?a");
        let buf_typed = render_frame_sized(&app, 120, 30).0;
        let (top_y, left_x, right_x) = find_chat_bounds(&buf_typed);
        let chat_cols = ratatui::layout::Rect {
            x: left_x,
            y: top_y,
            width: right_x - left_x + 1,
            height: buf_typed.area.height - top_y,
        };
        assert!(
            rect_text(&buf_typed, chat_cols).contains("jk ?a"),
            "karakter j, k, spasi, ?, a harus masuk ke input chat:\n{}",
            rect_text(&buf_typed, chat_cols)
        );

        app.on_key(press(KeyCode::Char(' ')));
        app.on_key(ctrl(a));
        app.on_key(ctrl(c));
        app.on_key(ctrl(d));
        app.on_key(ctrl(r));
        assert_eq!(app.selected, before_selected);
        assert_eq!(app.cursor, 0);
        assert_eq!(app.category, 0);
        assert!(app.dry_run);
        assert!(!matches!(app.mode, Mode::Confirm { .. }));
        assert!(!app.quit);
        let buf_still = render_frame_sized(&app, 120, 30).0;
        assert!(find_box_outer(&buf_still, "confirm").is_none());
        assert!(rect_text(&buf_still, buf_still.area).contains("Claude chat"));

        app.on_key(ctrl(q));
        assert!(app.quit, "Ctrl+Q harus tetap keluar saat chat fokus");
    }

    #[test]
    fn chat_wide_tab_switches_focus_preserves_input_syncs_title_and_borders() {
        let mut app = chat_panel_app("chat-wide-tab-focus");
        let buf_closed = render_frame_sized(&app, 120, 30).0;
        let kat_closed = find_box_outer(&buf_closed, "categories").expect("panel categories harus ada");
        let list_closed = find_box_outer(&buf_closed, "findings").expect("panel findings harus ada");
        let focused_corner = panel_corner(&buf_closed, list_closed);
        let unfocused_corner = panel_corner(&buf_closed, kat_closed);
        assert_eq!(focused_corner.0, "┏", "panel fokus harus memakai border tebal");
        assert_ne!(focused_corner, unfocused_corner);

        // Buka chat di layout lebar: fokus awal ada di chat dengan border tebal.
        let buf_open = open_chat_at(&mut app, 120, 30);
        let kat_open = find_box_outer(&buf_open, "categories").expect("categories harus tetap terlihat");
        let list_open = find_box_outer(&buf_open, "findings").expect("findings harus tetap terlihat");
        let chat_open = find_box_outer(&buf_open, "Claude chat: Android Cache 1").expect("panel chat harus ada");
        assert_eq!(
            panel_corner(&buf_open, chat_open),
            focused_corner,
            "chat harus fokus saat dibuka"
        );
        assert_eq!(panel_corner(&buf_open, list_open), unfocused_corner);
        assert_eq!(panel_corner(&buf_open, kat_open), unfocused_corner);

        type_str(&mut app, "halo-unik");
        let buf_typed = render_frame_sized(&app, 120, 30).0;
        let (chat_top, chat_left, chat_right) = find_chat_bounds(&buf_typed);
        let chat_cols = ratatui::layout::Rect {
            x: chat_left,
            y: chat_top,
            width: chat_right - chat_left + 1,
            height: buf_typed.area.height - chat_top,
        };
        assert!(rect_text(&buf_typed, chat_cols).contains("halo-unik"));

        // Tab memindahkan fokus ke temuan sambil chat tetap terbuka dan input tersimpan.
        app.on_key(press(KeyCode::Tab));
        assert_eq!(app.focus, Focus::Findings);
        let buf_list = render_frame_sized(&app, 120, 30).0;
        let kat_list = find_box_outer(&buf_list, "categories").expect("categories harus tetap terlihat");
        let list_list = find_box_outer(&buf_list, "findings").expect("findings harus tetap terlihat");
        let chat_list = find_box_outer(&buf_list, "Claude chat: Android Cache 1").expect("chat harus tetap terbuka");
        assert_eq!(
            panel_corner(&buf_list, list_list),
            focused_corner,
            "findings harus fokus setelah Tab"
        );
        assert_eq!(panel_corner(&buf_list, chat_list), unfocused_corner);
        assert_eq!(panel_corner(&buf_list, kat_list), unfocused_corner);
        assert!(rect_text(&buf_list, chat_cols).contains("halo-unik"));

        // Saat daftar fokus: Down/Up menggerakkan cursor dan judul chat mengikuti item yang disorot.
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.cursor, 1);
        let buf_down = render_frame_sized(&app, 120, 30).0;
        assert!(
            find_box_outer(&buf_down, "Claude chat: Android Cache 2").is_some(),
            "judul chat harus mengikuti item cursor=1:\n{}",
            rect_text(&buf_down, buf_down.area)
        );
        app.on_key(press(KeyCode::Up));
        assert_eq!(app.cursor, 0);
        let buf_up = render_frame_sized(&app, 120, 30).0;
        assert!(find_box_outer(&buf_up, "Claude chat: Android Cache 1").is_some());

        // Spasi memilih item; huruf biasa tidak mengubah input chat.
        app.on_key(press(KeyCode::Char(' ')));
        assert!(app.selected.contains("android-1"));
        type_str(&mut app, "xyz");
        let buf_letters = render_frame_sized(&app, 120, 30).0;
        let chat_after_letters = rect_text(&buf_letters, chat_cols);
        assert!(chat_after_letters.contains("halo-unik"));
        assert!(
            !chat_after_letters.contains("xyz"),
            "mengetik huruf saat daftar fokus tidak boleh mengubah input chat"
        );

        // Left/Right berpindah antara kategori dan temuan; judul chat mengikuti item yang disorot.
        app.on_key(press(KeyCode::Left));
        assert_eq!(app.focus, Focus::Categories);
        let buf_cat = render_frame_sized(&app, 120, 30).0;
        assert_eq!(
            panel_corner(&buf_cat, find_box_outer(&buf_cat, "categories").unwrap()),
            focused_corner
        );
        assert_eq!(
            panel_corner(&buf_cat, find_box_outer(&buf_cat, "findings").unwrap()),
            unfocused_corner
        );
        assert_eq!(
            panel_corner(&buf_cat, find_box_outer(&buf_cat, "Claude chat").unwrap()),
            unfocused_corner
        );

        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Down));
        assert_eq!(app.category, 2);
        let buf_paket = render_frame_sized(&app, 120, 30).0;
        assert!(
            find_box_outer(&buf_paket, "Claude chat: Paket Cache 1").is_some(),
            "judul chat harus mengikuti item setelah pindah kategori:\n{}",
            rect_text(&buf_paket, buf_paket.area)
        );
        app.on_key(press(KeyCode::Right));
        assert_eq!(app.focus, Focus::Findings);

        // Tab kembali ke chat: border fokus kembali ke chat dan input lama bisa dilanjutkan.
        app.on_key(press(KeyCode::Tab));
        let buf_back = render_frame_sized(&app, 120, 30).0;
        assert_eq!(
            panel_corner(
                &buf_back,
                find_box_outer(&buf_back, "Claude chat: Paket Cache 1").unwrap()
            ),
            focused_corner,
            "Tab kedua harus mengembalikan fokus ke chat"
        );
        assert_eq!(
            panel_corner(&buf_back, find_box_outer(&buf_back, "findings").unwrap()),
            unfocused_corner
        );
        type_str(&mut app, " ok");
        let buf_appended = render_frame_sized(&app, 120, 30).0;
        assert!(
            rect_text(&buf_appended, chat_cols).contains("halo-unik ok"),
            "input lama harus terjaga dan bisa dilanjutkan setelah Tab kembali ke chat"
        );

        // Esc dari fokus chat menutup chat; saat tertutup, Tab kembali mengganti kategori.
        let cat_before = app.category;
        let cat_count = app.categories().len();
        app.on_key(press(KeyCode::Esc));
        let buf_esc1 = render_frame_sized(&app, 120, 30).0;
        assert!(
            !rect_text(&buf_esc1, buf_esc1.area).contains("Claude chat"),
            "Esc dari fokus chat harus menutup chat"
        );
        app.on_key(press(KeyCode::Tab));
        assert_eq!(app.category, (cat_before + 1) % cat_count);

        // Esc dari fokus daftar juga menutup chat.
        let _ = open_chat_at(&mut app, 120, 30);
        app.on_key(press(KeyCode::Tab));
        assert_eq!(app.focus, Focus::Findings);
        app.on_key(press(KeyCode::Esc));
        let buf_esc2 = render_frame_sized(&app, 120, 30).0;
        assert!(
            !rect_text(&buf_esc2, buf_esc2.area).contains("Claude chat"),
            "Esc dari fokus daftar harus menutup chat"
        );
    }

    #[test]
    fn chat_wide_confirm_popup_from_list_focus_keeps_chat_open_after_cancel() {
        let mut app = chat_panel_app("chat-wide-confirm");
        assert!(app.dry_run, "harus dry_run agar tidak pernah menghapus sungguhan");
        let clean_key = app.cfg.keys.clean;

        let _ = open_chat_at(&mut app, 120, 30);
        app.on_key(press(KeyCode::Tab));
        assert_eq!(app.focus, Focus::Findings);
        app.on_key(press(KeyCode::Char(' ')));
        assert!(!app.selected.is_empty());

        app.on_key(ctrl(clean_key));
        assert!(
            matches!(app.mode, Mode::Confirm { .. }),
            "Ctrl+C dari fokus daftar saat chat terbuka harus membuka popup konfirmasi"
        );
        wait_confirm(&mut app);
        let buf_confirm = render_frame_sized(&app, 120, 30).0;
        let inner = find_box_inner(&buf_confirm, "confirm");
        assert!(
            rect_text(&buf_confirm, inner).contains("Android Cache 1"),
            "popup konfirmasi harus menampilkan item terpilih:\n{}",
            rect_text(&buf_confirm, inner)
        );

        app.on_key(press(KeyCode::Char('x')));
        assert!(
            !matches!(app.mode, Mode::Confirm { .. }),
            "tombol lain harus membatalkan konfirmasi"
        );
        let buf_after = render_frame_sized(&app, 120, 30).0;
        assert!(find_box_outer(&buf_after, "confirm").is_none());
        assert!(
            find_box_outer(&buf_after, "Claude chat: Android Cache 1").is_some(),
            "panel chat harus tetap terbuka setelah konfirmasi dibatalkan:\n{}",
            rect_text(&buf_after, buf_after.area)
        );
    }

    const CONTRAST_PRESETS: [&str; 3] = ["catppuccin-mocha", "gruvbox", "terminal"];
    const CONTRAST_WIDTHS: [u16; 2] = [130, 80];

    fn chat_contrast_app(name: &str, preset: &str) -> App {
        let mut app = panel_app(name, preset);
        app.cfg.ai.enabled = true;
        app.cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        app.check_claude();
        while app.checking.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        app
    }

    fn render_with_cursor(app: &App, width: u16, height: u16) -> (ratatui::buffer::Buffer, ratatui::layout::Position) {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                crate::ui::draw(f, app);
            })
            .unwrap();
        let pos = terminal.get_cursor_position().unwrap();
        (terminal.backend().buffer().clone(), pos)
    }

    fn list_panel_colors(app: &App, width: u16, height: u16) -> (ratatui::style::Color, ratatui::style::Color) {
        let buf = render_frame_sized(app, width, height).0;
        let list = find_box_outer(&buf, "findings").expect("panel findings harus ada");
        let kat = find_box_outer(&buf, "categories").expect("panel categories harus ada");
        let accent = cell_fg(&buf[(list.x, list.y)]);
        let muted = cell_fg(&buf[(kat.x, kat.y)]);
        assert_ne!(accent, muted, "warna aksen dan muted harus berbeda");
        (accent, muted)
    }

    fn chat_column_rect(buf: &ratatui::buffer::Buffer) -> ratatui::layout::Rect {
        let (top, left, right) = find_chat_bounds(buf);
        ratatui::layout::Rect {
            x: left,
            y: top,
            width: right - left + 1,
            height: buf.area.height - top,
        }
    }

    fn find_text_span(
        buf: &ratatui::buffer::Buffer,
        rect: ratatui::layout::Rect,
        needle: &str,
    ) -> Option<(u16, u16, u16)> {
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                if let Some(end) = row_matches_at(buf, y, x, rect.right(), needle) {
                    return Some((y, x, end));
                }
            }
        }
        None
    }

    fn find_enclosing_box(
        buf: &ratatui::buffer::Buffer,
        bounds: ratatui::layout::Rect,
        x_start: u16,
        x_end: u16,
        y: u16,
    ) -> Option<ratatui::layout::Rect> {
        let top_lefts = ["╭", "┌", "┏"];
        let top_rights = ["╮", "┐", "┓"];
        let bot_lefts = ["╰", "└", "┗"];
        let bot_rights = ["╯", "┘", "┛"];

        for ty in (bounds.y..y).rev() {
            for lx in (bounds.x..x_start).rev() {
                if !top_lefts.contains(&buf[(lx, ty)].symbol()) {
                    continue;
                }
                for rx in x_end..bounds.right() {
                    if !top_rights.contains(&buf[(rx, ty)].symbol()) {
                        continue;
                    }
                    if let Some(by) = ((y + 1)..bounds.bottom()).find(|&yy| {
                        bot_lefts.contains(&buf[(lx, yy)].symbol()) && bot_rights.contains(&buf[(rx, yy)].symbol())
                    }) {
                        return Some(ratatui::layout::Rect {
                            x: lx,
                            y: ty,
                            width: rx - lx + 1,
                            height: by - ty + 1,
                        });
                    }
                }
            }
        }
        None
    }

    fn assert_box_border_fg(
        buf: &ratatui::buffer::Buffer,
        rect: ratatui::layout::Rect,
        expected: ratatui::style::Color,
        muted: ratatui::style::Color,
        ctx: &str,
    ) {
        for (x, y) in [
            (rect.x, rect.y),
            (rect.right() - 1, rect.y),
            (rect.x, rect.bottom() - 1),
            (rect.right() - 1, rect.bottom() - 1),
        ] {
            let fg = cell_fg(&buf[(x, y)]);
            assert_eq!(
                fg, expected,
                "{ctx}: border di ({x},{y}) harus memakai warna aksen {expected:?}, dapat {fg:?}"
            );
            assert_ne!(
                fg, muted,
                "{ctx}: border di ({x},{y}) tidak boleh memakai warna muted {muted:?}"
            );
        }
    }

    fn assert_reset_plain_text(
        buf: &ratatui::buffer::Buffer,
        rect: ratatui::layout::Rect,
        needle: &str,
        muted: ratatui::style::Color,
        ctx: &str,
    ) -> (u16, u16, u16) {
        use ratatui::style::{Color, Modifier};

        let (y, x0, x1) = find_text_span(buf, rect, needle)
            .unwrap_or_else(|| panic!("{ctx}: teks '{needle}' tidak ditemukan:\n{}", rect_text(buf, rect)));
        for x in x0..x1 {
            let cell = &buf[(x, y)];
            if cell.symbol() != " " {
                let fg = cell_fg(cell);
                assert_eq!(
                    fg,
                    Color::Reset,
                    "{ctx}: teks '{needle}' harus punya fg Color::Reset, dapat {:?}",
                    cell.style()
                );
                assert_ne!(fg, muted, "{ctx}: teks '{needle}' tidak boleh memakai warna muted");
                assert!(
                    !cell_mod(cell).contains(Modifier::DIM),
                    "{ctx}: teks '{needle}' tidak boleh DIM, dapat {:?}",
                    cell.style()
                );
            }
        }
        (y, x0, x1)
    }

    fn is_reddish(color: ratatui::style::Color) -> bool {
        use ratatui::style::Color;
        match color {
            Color::Red | Color::LightRed => true,
            Color::Rgb(r, g, b) => r > g.saturating_add(65) && r > b.saturating_add(65),
            _ => false,
        }
    }

    #[test]
    fn chat_focused_border_title_and_intro_contrast_across_themes_and_widths() {
        for preset in CONTRAST_PRESETS {
            for width in CONTRAST_WIDTHS {
                let mut app = chat_contrast_app(&format!("chat-intro-{preset}-{width}"), preset);
                let (accent, muted) = list_panel_colors(&app, width, 30);
                let buf = open_chat_at(&mut app, width, 30);
                let ctx = format!("chat intro preset={preset} width={width}");

                let chat_box = find_box_outer(&buf, "Claude chat")
                    .unwrap_or_else(|| panic!("{ctx}: panel chat tidak ditemukan:\n{}", rect_text(&buf, buf.area)));
                assert_box_border_fg(&buf, chat_box, accent, muted, &ctx);

                let title_row = ratatui::layout::Rect {
                    x: chat_box.x,
                    y: chat_box.y,
                    width: chat_box.width,
                    height: 1,
                };
                let (ty, tx0, tx1) = find_text_span(&buf, title_row, "Claude chat")
                    .unwrap_or_else(|| panic!("{ctx}: judul 'Claude chat' tidak ditemukan"));
                for x in tx0..tx1 {
                    if buf[(x, ty)].symbol() != " " {
                        assert_eq!(
                            cell_fg(&buf[(x, ty)]),
                            accent,
                            "{ctx}: judul chat harus memakai warna aksen {accent:?}, dapat {:?}",
                            buf[(x, ty)].style()
                        );
                    }
                }

                assert_reset_plain_text(&buf, chat_column_rect(&buf), "Ask anything", muted, &ctx);
            }
        }
    }

    #[test]
    fn chat_history_turns_contrast_across_themes_and_widths() {
        use ratatui::style::{Color, Modifier};

        for preset in CONTRAST_PRESETS {
            for width in CONTRAST_WIDTHS {
                let mut app = chat_contrast_app(&format!("chat-hist-{preset}-{width}"), preset);
                let (_, muted) = list_panel_colors(&app, width, 40);
                let _ = open_chat_at(&mut app, width, 40);
                app.chat = vec![
                    ai::Turn {
                        item: "Cache1".into(),
                        question: "Aman dihapus?".into(),
                        answer: "Ya, aman dibersihkan.".into(),
                        ok: true,
                    },
                    ai::Turn {
                        item: "Cache2".into(),
                        question: "Cek lagi?".into(),
                        answer: "Gagal panggil AI.".into(),
                        ok: false,
                    },
                ];

                let buf = render_frame_sized(&app, width, 40).0;
                let chat_cols = chat_column_rect(&buf);
                let ctx = format!("chat history preset={preset} width={width}");

                for (chip_text, q_text) in [("You (Cache1)", "Aman dihapus?"), ("You (Cache2)", "Cek lagi?")] {
                    let (cy, cx0, cx1) = find_text_span(&buf, chat_cols, chip_text).unwrap_or_else(|| {
                        panic!(
                            "{ctx}: chip '{chip_text}' tidak ditemukan:\n{}",
                            rect_text(&buf, chat_cols)
                        )
                    });
                    for x in cx0..cx1 {
                        let cell = &buf[(x, cy)];
                        assert!(
                            is_highlighted(cell),
                            "{ctx}: chip '{chip_text}' harus tersorot (bg atau REVERSED), dapat {:?}",
                            cell.style()
                        );
                        assert!(
                            cell_mod(cell).contains(Modifier::BOLD),
                            "{ctx}: chip '{chip_text}' harus BOLD, dapat {:?}",
                            cell.style()
                        );
                        if cell_bg(cell) != Color::Reset {
                            assert_ne!(
                                cell_fg(cell),
                                cell_bg(cell),
                                "{ctx}: chip '{chip_text}' harus punya fg != bg"
                            );
                        }
                    }

                    let (qy, qx0, qx1) = find_text_span(&buf, chat_cols, q_text).unwrap_or_else(|| {
                        panic!(
                            "{ctx}: pertanyaan '{q_text}' tidak ditemukan:\n{}",
                            rect_text(&buf, chat_cols)
                        )
                    });
                    for x in qx0..qx1 {
                        let cell = &buf[(x, qy)];
                        if cell.symbol() != " " {
                            assert!(
                                cell_mod(cell).contains(Modifier::BOLD),
                                "{ctx}: pertanyaan '{q_text}' harus BOLD, dapat {:?}",
                                cell.style()
                            );
                            assert!(
                                !cell_mod(cell).contains(Modifier::DIM),
                                "{ctx}: pertanyaan '{q_text}' tidak boleh DIM, dapat {:?}",
                                cell.style()
                            );
                        }
                    }
                }

                let (ay, ax0, ax1) = assert_reset_plain_text(&buf, chat_cols, "Ya, aman dibersihkan.", muted, &ctx);
                for x in ax0..ax1 {
                    let cell = &buf[(x, ay)];
                    if cell.symbol() != " " {
                        assert!(
                            !cell_mod(cell).contains(Modifier::BOLD) && !is_highlighted(cell),
                            "{ctx}: jawaban AI harus dibedakan dari pertanyaan (tidak bold/tersorot), dapat {:?}",
                            cell.style()
                        );
                    }
                }

                let (ey, ex0, ex1) = find_text_span(&buf, chat_cols, "Gagal panggil AI.")
                    .unwrap_or_else(|| panic!("{ctx}: jawaban error tidak ditemukan:\n{}", rect_text(&buf, chat_cols)));
                for x in ex0..ex1 {
                    let cell = &buf[(x, ey)];
                    if cell.symbol() != " " {
                        let fg = cell_fg(cell);
                        assert_ne!(fg, Color::Reset, "{ctx}: jawaban error tidak boleh Color::Reset");
                        assert_ne!(fg, muted, "{ctx}: jawaban error tidak boleh warna muted");
                        assert!(
                            is_reddish(fg),
                            "{ctx}: jawaban error harus warna kemerahan, dapat {fg:?}"
                        );
                        assert!(
                            !cell_mod(cell).contains(Modifier::DIM),
                            "{ctx}: jawaban error tidak boleh DIM, dapat {:?}",
                            cell.style()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn chat_input_box_border_placeholder_and_cursor_across_themes_and_widths() {
        for preset in CONTRAST_PRESETS {
            for width in CONTRAST_WIDTHS {
                let mut app = chat_contrast_app(&format!("chat-input-{preset}-{width}"), preset);
                let (accent, muted) = list_panel_colors(&app, width, 30);
                let _ = open_chat_at(&mut app, width, 30);
                let ctx = format!("chat input preset={preset} width={width}");

                let (buf_empty, cursor_empty) = render_with_cursor(&app, width, 30);
                let chat_cols = chat_column_rect(&buf_empty);
                let (py, px0, px1) = assert_reset_plain_text(&buf_empty, chat_cols, "Type a question...", muted, &ctx);

                let input_box = find_enclosing_box(&buf_empty, chat_cols, px0, px1, py).unwrap_or_else(|| {
                    panic!(
                        "{ctx}: kotak input ber-border tidak ditemukan:\n{}",
                        rect_text(&buf_empty, chat_cols)
                    )
                });
                assert!(
                    input_box.y > chat_cols.y,
                    "{ctx}: kotak input harus punya border sendiri yang terpisah dari panel chat"
                );
                assert_box_border_fg(&buf_empty, input_box, accent, muted, &format!("{ctx} (input)"));

                let input_inner = ratatui::layout::Rect {
                    x: input_box.x + 1,
                    y: input_box.y + 1,
                    width: input_box.width.saturating_sub(2),
                    height: input_box.height.saturating_sub(2),
                };
                assert!(
                    input_inner.contains(cursor_empty),
                    "{ctx}: kursor ({cursor_empty:?}) harus berada di dalam kotak input ({input_inner:?})"
                );

                type_str(&mut app, "halo");
                let (buf_typed, cursor_typed) = render_with_cursor(&app, width, 30);
                let typed_text = rect_text(&buf_typed, input_inner);
                assert!(
                    typed_text.contains("halo"),
                    "{ctx}: ketikan 'halo' harus tampil di kotak input:\n{typed_text}"
                );
                assert!(
                    !typed_text.contains("Type a question..."),
                    "{ctx}: placeholder harus hilang setelah mengetik:\n{typed_text}"
                );
                assert!(
                    input_inner.contains(cursor_typed) && cursor_typed.x > cursor_empty.x,
                    "{ctx}: kursor ({cursor_typed:?}) harus tetap di dalam kotak input ({input_inner:?}) dan bergeser ke kanan"
                );

                if width >= 100 {
                    app.on_key(press(KeyCode::Tab));
                    assert_eq!(app.focus, Focus::Findings, "{ctx}: Tab harus memfokuskan daftar temuan");
                    let (buf_list, cursor_list) = render_with_cursor(&app, width, 30);
                    let list_chat_cols = chat_column_rect(&buf_list);
                    let (hy, hx0, hx1) = find_text_span(&buf_list, list_chat_cols, "halo").unwrap_or_else(|| {
                        panic!(
                            "{ctx}: ketikan 'halo' harus tetap tampil setelah Tab:\n{}",
                            rect_text(&buf_list, list_chat_cols)
                        )
                    });
                    let list_input_box = find_enclosing_box(&buf_list, list_chat_cols, hx0, hx1, hy)
                        .unwrap_or_else(|| panic!("{ctx}: kotak input harus tetap ber-border setelah Tab"));
                    assert!(
                        !list_input_box.contains(cursor_list),
                        "{ctx}: kursor ({cursor_list:?}) tidak boleh di kotak input ({list_input_box:?}) saat temuan fokus"
                    );
                }
            }
        }
    }

    fn inner_rect(rect: ratatui::layout::Rect) -> ratatui::layout::Rect {
        ratatui::layout::Rect {
            x: rect.x + 1,
            y: rect.y + 1,
            width: rect.width.saturating_sub(2),
            height: rect.height.saturating_sub(2),
        }
    }

    fn row_text(buf: &ratatui::buffer::Buffer, rect: ratatui::layout::Rect, row: u16) -> String {
        let y = rect.y + row;
        (rect.x..rect.right()).map(|x| buf[(x, y)].symbol()).collect()
    }

    fn find_input_box(buf: &ratatui::buffer::Buffer) -> ratatui::layout::Rect {
        let chat_cols = chat_column_rect(buf);
        let hist = find_box_outer(buf, "Claude chat").expect("panel chat harus ada");
        let top_lefts = ["╭", "┌", "┏"];
        let top_rights = ["╮", "┐", "┓"];
        let bot_lefts = ["╰", "└", "┗"];
        let bot_rights = ["╯", "┘", "┛"];

        for ty in hist.bottom()..chat_cols.bottom() {
            for lx in chat_cols.x..chat_cols.right() {
                if !top_lefts.contains(&buf[(lx, ty)].symbol()) {
                    continue;
                }
                if let Some(rx) = ((lx + 2)..chat_cols.right())
                    .rev()
                    .find(|&x| top_rights.contains(&buf[(x, ty)].symbol()))
                {
                    if let Some(by) = ((ty + 2)..chat_cols.bottom()).find(|&yy| {
                        bot_lefts.contains(&buf[(lx, yy)].symbol()) && bot_rights.contains(&buf[(rx, yy)].symbol())
                    }) {
                        return ratatui::layout::Rect {
                            x: lx,
                            y: ty,
                            width: rx - lx + 1,
                            height: by - ty + 1,
                        };
                    }
                }
            }
        }
        panic!("kotak input chat tidak ditemukan:\n{}", rect_text(buf, chat_cols));
    }

    fn assert_footer_pairs(
        buf: &ratatui::buffer::Buffer,
        rect: ratatui::layout::Rect,
        pairs: &[(&str, &str)],
        ctx: &str,
    ) {
        for &pair in pairs {
            assert_key_hint_pairs(buf, rect, &[pair], false, ctx);
        }
    }

    #[test]
    fn footer_adapts_to_chat_state_and_keeps_panel_heights_on_tab() {
        const LIST_ONLY_HINTS: [&str; 10] = [
            "Select",
            "Unselect",
            "Select all safe",
            "Clean",
            "Disable dry-run",
            "Enable dry-run",
            "Categories",
            "Rescan",
            "Move in active panel",
            "Switch panel",
        ];
        const LIST_WITH_CHAT_PAIRS: [(&str, &str); 11] = [
            ("↑/↓ (k/j)", "Move in active panel"),
            ("←/→", "Switch panel (categories/findings)"),
            ("Enter", "Open"),
            ("Space", "Select"),
            ("Ctrl+A", "Select all safe"),
            ("Ctrl+C", "Clean"),
            ("Ctrl+D", "Disable dry-run"),
            ("Tab", "Switch to chat"),
            ("Esc", "Close chat"),
            ("Ctrl+R", "Rescan"),
            ("Ctrl+Q", "Quit"),
        ];

        // Wide 130: chat tertutup -> chat fokus -> Tab ke temuan -> Tab kembali ke chat -> Esc tutup.
        let mut app = chat_panel_app("footer-chat-wide");
        let (buf_closed, areas_closed) = render_frame_sized(&app, 130, 40);
        assert_key_hint_pairs(
            &buf_closed,
            footer_rect(&buf_closed, &areas_closed),
            &DEFAULT_FOOTER_PAIRS,
            false,
            "footer wide tertutup",
        );

        let _ = open_chat_at(&mut app, 130, 40);
        let (buf_chat, areas_chat) = render_frame_sized(&app, 130, 40);
        let bar_chat = footer_rect(&buf_chat, &areas_chat);
        let text_chat = rect_text(&buf_chat, bar_chat);
        assert_footer_pairs(
            &buf_chat,
            bar_chat,
            &[("Tab", "Switch to findings"), ("Esc", "Close chat"), ("Ctrl+Q", "Quit")],
            "footer wide chat fokus",
        );
        for forbidden in LIST_ONLY_HINTS {
            assert!(
                !text_chat.contains(forbidden),
                "footer wide chat fokus tidak boleh memuat '{forbidden}':\n{text_chat}"
            );
        }
        let chat_heights = (
            bar_chat.height,
            find_box_outer(&buf_chat, "categories").unwrap().height,
            find_box_outer(&buf_chat, "findings").unwrap().height,
            find_box_outer(&buf_chat, "details").unwrap().height,
            areas_chat.chat.expect("area chat harus ada").height,
        );

        app.on_key(press(KeyCode::Tab));
        let (buf_list, areas_list) = render_frame_sized(&app, 130, 40);
        let bar_list = footer_rect(&buf_list, &areas_list);
        let text_list = rect_text(&buf_list, bar_list);
        assert_footer_pairs(&buf_list, bar_list, &LIST_WITH_CHAT_PAIRS, "footer wide temuan+chat");
        assert!(
            !text_list.contains("Tab  Categories") && !text_list.contains("Categories"),
            "footer wide temuan+chat tidak boleh memuat 'Tab  Categories':\n{text_list}"
        );
        let list_heights = (
            bar_list.height,
            find_box_outer(&buf_list, "categories").unwrap().height,
            find_box_outer(&buf_list, "findings").unwrap().height,
            find_box_outer(&buf_list, "details").unwrap().height,
            areas_list.chat.expect("area chat harus ada").height,
        );
        assert_eq!(
            list_heights, chat_heights,
            "Tab pindah fokus tidak boleh mengubah tinggi footer atau panel di atasnya"
        );

        app.on_key(press(KeyCode::Tab));
        let (buf_back, areas_back) = render_frame_sized(&app, 130, 40);
        let bar_back = footer_rect(&buf_back, &areas_back);
        let back_heights = (
            bar_back.height,
            find_box_outer(&buf_back, "categories").unwrap().height,
            find_box_outer(&buf_back, "findings").unwrap().height,
            find_box_outer(&buf_back, "details").unwrap().height,
            areas_back.chat.expect("area chat harus ada").height,
        );
        assert_eq!(
            back_heights, chat_heights,
            "Tab kembali ke chat tidak boleh mengubah tinggi footer atau panel di atasnya"
        );
        assert_footer_pairs(
            &buf_back,
            bar_back,
            &[("Tab", "Switch to findings"), ("Esc", "Close chat"), ("Ctrl+Q", "Quit")],
            "footer wide kembali ke chat",
        );

        app.on_key(press(KeyCode::Esc));
        let (buf_reclosed, areas_reclosed) = render_frame_sized(&app, 130, 40);
        assert_key_hint_pairs(
            &buf_reclosed,
            footer_rect(&buf_reclosed, &areas_reclosed),
            &DEFAULT_FOOTER_PAIRS,
            false,
            "footer wide setelah Esc",
        );

        // Narrow 80: chat tertutup -> chat fokus.
        let mut narrow = chat_panel_app("footer-chat-narrow");
        let (buf_n_closed, areas_n_closed) = render_frame_sized(&narrow, 80, 40);
        assert_key_hint_pairs(
            &buf_n_closed,
            footer_rect(&buf_n_closed, &areas_n_closed),
            &DEFAULT_FOOTER_PAIRS,
            false,
            "footer narrow tertutup",
        );

        let _ = open_chat_at(&mut narrow, 80, 40);
        let (buf_n_chat, areas_n_chat) = render_frame_sized(&narrow, 80, 40);
        let bar_n_chat = footer_rect(&buf_n_chat, &areas_n_chat);
        let text_n_chat = rect_text(&buf_n_chat, bar_n_chat);
        assert_footer_pairs(
            &buf_n_chat,
            bar_n_chat,
            &[("Esc", "Close chat"), ("Ctrl+Q", "Quit")],
            "footer narrow chat fokus",
        );
        assert!(
            !text_n_chat.contains("Switch to findings"),
            "footer narrow tidak boleh memuat 'Switch to findings':\n{text_n_chat}"
        );
        for forbidden in LIST_ONLY_HINTS {
            assert!(
                !text_n_chat.contains(forbidden),
                "footer narrow chat fokus tidak boleh memuat '{forbidden}':\n{text_n_chat}"
            );
        }
    }

    #[test]
    fn chat_input_wraps_words_splits_long_word_and_tracks_cursor() {
        use ratatui::layout::Position;

        for width in [130u16, 80u16] {
            let ctx = format!("chat input wrap width={width}");
            let mut app = chat_panel_app(&format!("input-wrap-{width}"));
            let _ = open_chat_at(&mut app, width, 40);

            let (buf0, cur0) = render_with_cursor(&app, width, 40);
            let in0 = inner_rect(find_input_box(&buf0));
            let w = usize::from(in0.width);
            assert_eq!(in0.height, 1, "{ctx}: kotak input kosong harus 1 baris teks");
            assert!(w >= 20, "{ctx}: lebar kotak input terlalu sempit: {w}");
            assert!(
                rect_text(&buf0, in0).contains("Type a question..."),
                "{ctx}: placeholder harus tampil saat kosong"
            );
            assert_eq!(
                cur0,
                Position::new(in0.x, in0.y),
                "{ctx}: kursor awal harus di sudut kiri atas kotak input"
            );

            // Bungkus per kata: kata awal tetap terlihat, kata panjang turun ke baris baru.
            let first_line = format!("awal {}", "b".repeat(w - 10));
            type_str(&mut app, &format!("{first_line} panjang"));
            let (buf1, cur1) = render_with_cursor(&app, width, 40);
            let in1 = inner_rect(find_input_box(&buf1));
            assert_eq!(in1.height, 2, "{ctx}: kotak input harus membesar ke 2 baris teks");
            assert_eq!(
                row_text(&buf1, in1, 0).trim_end(),
                first_line.as_str(),
                "{ctx}: baris pertama harus mempertahankan kata awal tanpa memecah 'panjang'"
            );
            assert_eq!(
                row_text(&buf1, in1, 1).trim_end(),
                "panjang",
                "{ctx}: baris kedua harus berisi kata 'panjang'"
            );
            assert_eq!(
                cur1,
                Position::new(in1.x + 7, in1.y + 1),
                "{ctx}: kursor harus tepat setelah huruf terakhir 'panjang'"
            );

            // Spasi di akhir menggeser kursor ke kanan.
            app.on_key(press(KeyCode::Char(' ')));
            let (buf2, cur2) = render_with_cursor(&app, width, 40);
            let in2 = inner_rect(find_input_box(&buf2));
            assert_eq!(in2.height, 2, "{ctx}: spasi di akhir baris tidak penuh tetap 2 baris");
            assert_eq!(
                cur2,
                Position::new(in2.x + 8, in2.y + 1),
                "{ctx}: spasi di akhir harus menggeser kursor 1 kolom ke kanan"
            );

            // Reset lewat Esc lalu buka lagi untuk uji baris tepat penuh & satu kata sangat panjang.
            app.on_key(press(KeyCode::Esc));
            let _ = open_chat_at(&mut app, width, 40);

            let full_word = "a".repeat(w);
            type_str(&mut app, &full_word);
            let (buf_full, cur_full) = render_with_cursor(&app, width, 40);
            let in_full = inner_rect(find_input_box(&buf_full));
            assert_eq!(
                in_full.height, 2,
                "{ctx}: baris tepat penuh ({w} kolom) harus membuka baris baru untuk kursor"
            );
            assert_eq!(row_text(&buf_full, in_full, 0), full_word);
            assert!(row_text(&buf_full, in_full, 1).trim().is_empty());
            assert_eq!(
                cur_full,
                Position::new(in_full.x, in_full.y + 1),
                "{ctx}: saat baris terakhir tepat penuh, kursor harus di awal baris baru"
            );

            type_str(&mut app, "bcdef");
            let (buf_split, cur_split) = render_with_cursor(&app, width, 40);
            let in_split = inner_rect(find_input_box(&buf_split));
            assert_eq!(
                in_split.height, 2,
                "{ctx}: satu kata panjang ({w}+5) harus terpecah ke 2 baris"
            );
            assert_eq!(row_text(&buf_split, in_split, 0), full_word);
            assert_eq!(row_text(&buf_split, in_split, 1).trim_end(), "bcdef");
            assert_eq!(
                cur_split,
                Position::new(in_split.x + 5, in_split.y + 1),
                "{ctx}: kursor harus tepat setelah sisa kata panjang yang terpecah"
            );
        }
    }

    #[test]
    fn chat_input_grows_to_ten_rows_scrolls_and_submits_full_text() {
        use ratatui::layout::Position;

        for width in [130u16, 80u16] {
            let ctx = format!("chat input 10-row width={width}");
            let mut app = chat_panel_app(&format!("input-scroll-{width}"));
            app.cfg.ai.command = "/usr/bin/false".into(); // status tidak diketahui: kirim tidak diblokir
            app.cfg.ai.share_listing = false;
            let _ = open_chat_at(&mut app, width, 40);

            let (buf0, _) = render_with_cursor(&app, width, 40);
            let w = usize::from(inner_rect(find_input_box(&buf0)).width);
            let word_len = w / 2 + 2;
            let words: Vec<String> = (1..=12)
                .map(|i| format!("W{i:02}_{}", "x".repeat(word_len - 4)))
                .collect();

            for (idx, word) in words.iter().take(10).enumerate() {
                if idx > 0 {
                    app.on_key(press(KeyCode::Char(' ')));
                }
                type_str(&mut app, word);
                let (buf, cur) = render_with_cursor(&app, width, 40);
                let inner = inner_rect(find_input_box(&buf));
                let expected_rows = u16::try_from(idx + 1).unwrap();
                assert_eq!(
                    inner.height, expected_rows,
                    "{ctx}: kotak input harus membesar ke {expected_rows} baris"
                );
                assert_eq!(
                    cur,
                    Position::new(inner.x + u16::try_from(word_len).unwrap(), inner.y + expected_rows - 1),
                    "{ctx}: kursor pada baris {expected_rows} harus tepat setelah kata terakhir"
                );
                if idx == 9 {
                    for (row, expected) in words.iter().take(10).enumerate() {
                        assert_eq!(
                            row_text(&buf, inner, u16::try_from(row).unwrap()).trim_end(),
                            expected.as_str(),
                            "{ctx}: baris {row} harus menampilkan {expected}"
                        );
                    }
                }
            }

            // Lewat 10 baris: tetap maksimal 10 baris, menampilkan 10 baris terakhir, teks paling awal tergulir keluar.
            for word in &words[10..] {
                app.on_key(press(KeyCode::Char(' ')));
                type_str(&mut app, word);
            }
            let (buf_over, cur_over) = render_with_cursor(&app, width, 40);
            let in_over = inner_rect(find_input_box(&buf_over));
            assert_eq!(in_over.height, 10, "{ctx}: tinggi kotak input maksimal 10 baris teks");
            let visible = rect_text(&buf_over, in_over);
            assert!(
                !visible.contains("W01_") && !visible.contains("W02_"),
                "{ctx}: teks paling awal harus tergulir keluar dari kotak input:\n{visible}"
            );
            for (row, expected) in words[2..12].iter().enumerate() {
                assert_eq!(
                    row_text(&buf_over, in_over, u16::try_from(row).unwrap()).trim_end(),
                    expected.as_str(),
                    "{ctx}: baris terlihat {row} harus menampilkan {expected}"
                );
            }
            assert_eq!(
                cur_over,
                Position::new(in_over.x + u16::try_from(word_len).unwrap(), in_over.y + 9),
                "{ctx}: kursor harus tetap terlihat di baris ke-10 setelah kata terakhir"
            );

            // Enter mengirim seluruh teks (termasuk yang tergulir keluar) dan kotak menyusut kembali ke 1 baris.
            app.on_key(press(KeyCode::Enter));
            let (buf_sent, cur_sent) = render_with_cursor(&app, width, 40);
            let in_sent = inner_rect(find_input_box(&buf_sent));
            assert_eq!(
                in_sent.height, 1,
                "{ctx}: setelah Enter kotak input harus menyusut ke 1 baris"
            );
            assert!(
                rect_text(&buf_sent, in_sent).contains("Type a question..."),
                "{ctx}: setelah Enter placeholder harus muncul kembali"
            );
            assert_eq!(
                cur_sent,
                Position::new(in_sent.x, in_sent.y),
                "{ctx}: setelah Enter kursor harus kembali ke awal kotak input"
            );

            let hist_box = find_box_outer(&buf_sent, "Claude chat").expect("panel chat harus ada");
            let hist_text = rect_text(&buf_sent, inner_rect(hist_box));
            for word in &words {
                assert!(
                    hist_text.contains(word.as_str()),
                    "{ctx}: Enter harus mengirim seluruh teks termasuk '{word}':\n{hist_text}"
                );
            }
        }
    }

    #[test]
    fn chat_input_clamps_on_short_terminal_preserving_history_and_cursor() {
        use ratatui::layout::Position;

        const HEIGHT: u16 = 20;
        let latest_answer = "Jawaban terbaru aman.";

        for width in [130u16, 80u16] {
            let ctx = format!("chat input short terminal width={width} height={HEIGHT}");
            let mut app = chat_panel_app(&format!("input-short-{width}"));
            app.cfg.ai.command = "/usr/bin/false".into(); // status tidak diketahui: kirim tidak diblokir
            let _ = open_chat_at(&mut app, width, HEIGHT);
            app.chat = vec![
                ai::Turn {
                    item: "Cache1".into(),
                    question: "Pertanyaan lama?".into(),
                    answer: "Jawaban lama.".into(),
                    ok: true,
                },
                ai::Turn {
                    item: "Cache2".into(),
                    question: "Apakah aman dihapus?".into(),
                    answer: latest_answer.into(),
                    ok: true,
                },
            ];

            let (buf0, _) = render_with_cursor(&app, width, HEIGHT);
            let w = usize::from(inner_rect(find_input_box(&buf0)).width);
            let word_len = w / 2 + 2;
            let words: Vec<String> = (1..=15)
                .map(|i| format!("D{i:02}_{}", "x".repeat(word_len - 4)))
                .collect();

            for (idx, word) in words.iter().enumerate() {
                if idx > 0 {
                    app.on_key(press(KeyCode::Char(' ')));
                }
                type_str(&mut app, word);
            }

            let (buf, cur) = render_with_cursor(&app, width, HEIGHT);
            let hist_box = find_box_outer(&buf, "Claude chat")
                .unwrap_or_else(|| panic!("{ctx}: panel chat tidak ditemukan:\n{}", rect_text(&buf, buf.area)));
            let input_box = find_input_box(&buf);
            let input_inner = inner_rect(input_box);

            assert!(
                hist_box.bottom() <= input_box.y,
                "{ctx}: kotak riwayat chat ({hist_box:?}) harus berada di atas kotak input ({input_box:?})"
            );
            assert!(
                input_inner.height >= 1 && input_inner.height < 10,
                "{ctx}: pada terminal pendek, kotak input harus lebih kecil dari 10 baris teks, dapat {}",
                input_inner.height
            );
            assert!(
                hist_box.height >= 8,
                "{ctx}: kotak riwayat chat harus tetap minimal 8 baris total termasuk border, dapat {}",
                hist_box.height
            );

            let hist_text = rect_text(&buf, inner_rect(hist_box));
            assert!(
                hist_text.contains(latest_answer),
                "{ctx}: kotak riwayat chat harus menampilkan jawaban terbaru '{latest_answer}':\n{hist_text}"
            );

            let visible_input = rect_text(&buf, input_inner);
            assert!(
                !visible_input.contains("D01_"),
                "{ctx}: awal draf panjang harus tergulir keluar:\n{visible_input}"
            );
            let last_word = words.last().unwrap();
            assert_eq!(
                row_text(&buf, input_inner, input_inner.height - 1).trim_end(),
                last_word.as_str(),
                "{ctx}: baris terakhir kotak input harus menampilkan ujung draf '{last_word}':\n{visible_input}"
            );
            assert!(
                input_inner.contains(cur),
                "{ctx}: kursor ({cur:?}) harus terlihat di dalam kotak input ({input_inner:?})"
            );
            assert_eq!(
                cur,
                Position::new(
                    input_inner.x + u16::try_from(word_len).unwrap(),
                    input_inner.y + input_inner.height - 1,
                ),
                "{ctx}: kursor harus tepat setelah karakter terakhir di baris bawah kotak input"
            );
        }
    }

    fn find_bubble_box(
        buf: &ratatui::buffer::Buffer,
        bounds: ratatui::layout::Rect,
        needle: &str,
        ctx: &str,
    ) -> (ratatui::layout::Rect, (u16, u16, u16)) {
        let span @ (y, x0, x1) = find_text_span(buf, bounds, needle)
            .unwrap_or_else(|| panic!("{ctx}: teks '{needle}' tidak ditemukan:\n{}", rect_text(buf, bounds)));
        let b = find_enclosing_box(buf, bounds, x0, x1, y).unwrap_or_else(|| {
            panic!(
                "{ctx}: bubble ber-border untuk '{needle}' tidak ditemukan:\n{}",
                rect_text(buf, bounds)
            )
        });
        assert!(
            matches!(buf[(b.x, y)].symbol(), "│" | "┃") && matches!(buf[(b.right() - 1, y)].symbol(), "│" | "┃"),
            "{ctx}: bubble untuk '{needle}' harus punya border vertikal di baris {y}:\n{}",
            rect_text(buf, bounds)
        );
        (b, span)
    }

    fn assert_bubble_aligned(bubble: ratatui::layout::Rect, bounds: ratatui::layout::Rect, right: bool, ctx: &str) {
        let left_gap = bubble.x.saturating_sub(bounds.x);
        let right_gap = bounds.right().saturating_sub(bubble.right());
        let max_w = (bounds.width * 4 / 5) + 2;
        assert!(
            bubble.width <= max_w && bubble.width + 2 < bounds.width,
            "{ctx}: lebar bubble ({}) melebihi ~80% lebar dalam panel ({})",
            bubble.width,
            bounds.width
        );
        if right {
            assert!(
                right_gap <= 2 && left_gap > right_gap,
                "{ctx}: bubble pengguna harus rata KANAN (left_gap={left_gap}, right_gap={right_gap}, bubble={bubble:?}, bounds={bounds:?})"
            );
        } else {
            assert!(
                left_gap <= 2 && right_gap > left_gap,
                "{ctx}: bubble AI harus rata KIRI (left_gap={left_gap}, right_gap={right_gap}, bubble={bubble:?}, bounds={bounds:?})"
            );
        }
    }

    fn bubble_label_band(bubble: ratatui::layout::Rect, bounds: ratatui::layout::Rect) -> ratatui::layout::Rect {
        let top = bubble.y.saturating_sub(1).max(bounds.y);
        ratatui::layout::Rect {
            x: bounds.x,
            y: top,
            width: bounds.width,
            height: bubble.bottom().saturating_sub(top),
        }
    }

    fn has_chip(buf: &ratatui::buffer::Buffer, rect: ratatui::layout::Rect, key: &str) -> bool {
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                if buf[(x, y)].symbol() == " " && is_highlighted(&buf[(x, y)]) {
                    if let Some(end) = row_matches_at(buf, y, x + 1, rect.right(), key) {
                        if end < rect.right() && buf[(end, y)].symbol() == " " && is_highlighted(&buf[(end, y)]) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn make_item_level(home: &std::path::Path, id: &str, category: &str, name: &str, level: Level, bytes: u64) -> Item {
        let mut item = make_item(home, id, category, name, bytes);
        item.rule.level = level;
        item
    }

    fn toggle_app(name: &str) -> App {
        let mut app = panel_app(name, "catppuccin-mocha");
        app.cfg.ai.enabled = false;
        app.cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        let home = app.home.clone();
        app.items = vec![
            make_item_level(&home, "android-a1", "Android", "Android Aman 1", Level::Aman, 1_048_576),
            make_item_level(&home, "android-a2", "Android", "Android Aman 2", Level::Aman, 2_097_152),
            make_item_level(&home, "android-c1", "Android", "Android Cek 1", Level::Cek, 524_288),
            make_item_level(
                &home,
                "android-j1",
                "Android",
                "Android Jangan 1",
                Level::Jangan,
                262_144,
            ),
            make_item_level(&home, "paket-a1", "Packages", "Paket Aman 1", Level::Aman, 4_194_304),
            make_item_level(&home, "paket-c1", "Packages", "Paket Cek 1", Level::Cek, 1_048_576),
        ];
        app.category = 0;
        app.cursor = 0;
        app.focus = Focus::Findings;
        app.selected.clear();
        app.dry_run = true;
        app
    }

    #[test]
    fn chat_bubbles_render_aligned_bordered_styled_and_wrapped_across_themes_and_widths() {
        use ratatui::style::{Color, Modifier};

        for preset in CONTRAST_PRESETS {
            for width in CONTRAST_WIDTHS {
                let mut app = chat_contrast_app(&format!("chat-bubbles-{preset}-{width}"), preset);
                let _ = open_chat_at(&mut app, width, 40);
                let ctx = format!("chat bubbles preset={preset} width={width}");

                app.chat = vec![
                    ai::Turn {
                        item: "Cache1".into(),
                        question: "Aman dihapus?".into(),
                        answer: "Ya, aman dibersihkan.".into(),
                        ok: true,
                    },
                    ai::Turn {
                        item: "Cache2".into(),
                        question: "Cek lagi?".into(),
                        answer: "Gagal panggil AI.".into(),
                        ok: false,
                    },
                ];

                let buf = render_frame_sized(&app, width, 40).0;
                let hist = inner_rect(
                    find_box_outer(&buf, "Claude chat").unwrap_or_else(|| panic!("{ctx}: panel chat tidak ditemukan")),
                );

                for (item, q_text, a_text, ok) in [
                    ("Cache1", "Aman dihapus?", "Ya, aman dibersihkan.", true),
                    ("Cache2", "Cek lagi?", "Gagal panggil AI.", false),
                ] {
                    let (ub, _) = find_bubble_box(&buf, hist, q_text, &ctx);
                    let (ab, (ay, ax0, ax1)) = find_bubble_box(&buf, hist, a_text, &ctx);
                    assert!(
                        ub.bottom() <= ab.y,
                        "{ctx}: bubble pengguna ({ub:?}) harus di atas dan terpisah dari bubble AI ({ab:?})"
                    );
                    assert_bubble_aligned(ub, hist, true, &ctx);
                    assert_bubble_aligned(ab, hist, false, &ctx);
                    assert_ne!(
                        cell_fg(&buf[(ub.x, ub.y)]),
                        cell_fg(&buf[(ab.x, ab.y)]),
                        "{ctx}: warna border bubble pengguna dan AI harus berbeda"
                    );
                    assert_ne!(
                        cell_fg(&buf[(ub.x, ub.bottom() - 1)]),
                        cell_fg(&buf[(ab.x, ab.bottom() - 1)]),
                        "{ctx}: warna border bawah bubble pengguna dan AI harus berbeda"
                    );

                    // Label pengirim 'You (item)' bergaya chip.
                    let user_label = format!("You ({item})");
                    let u_band = bubble_label_band(ub, hist);
                    let (uy, ux0, ux1) = find_text_span(&buf, u_band, &user_label).unwrap_or_else(|| {
                        panic!(
                            "{ctx}: label '{user_label}' tidak ditemukan:\n{}",
                            rect_text(&buf, u_band)
                        )
                    });
                    if uy >= ub.y {
                        assert!(
                            ux0 >= ub.x && ux1 <= ub.right(),
                            "{ctx}: label '{user_label}' di luar bubble"
                        );
                    } else {
                        assert!(
                            hist.right().saturating_sub(ux1) <= 3,
                            "{ctx}: label '{user_label}' harus rata kanan dengan bubble pengguna"
                        );
                    }
                    for x in ux0..ux1 {
                        let cell = &buf[(x, uy)];
                        assert!(
                            is_highlighted(cell) && cell_mod(cell).contains(Modifier::BOLD),
                            "{ctx}: label '{user_label}' harus mempertahankan gaya chip tersorot+BOLD, dapat {:?}",
                            cell.style()
                        );
                        if cell_bg(cell) != Color::Reset {
                            assert_ne!(
                                cell_fg(cell),
                                cell_bg(cell),
                                "{ctx}: chip '{user_label}' harus fg != bg"
                            );
                        }
                    }

                    // Label pengirim 'Claude' pada bubble AI.
                    let a_band = bubble_label_band(ab, hist);
                    let (cy, cx0, cx1) = find_text_span(&buf, a_band, "Claude").unwrap_or_else(|| {
                        panic!("{ctx}: label 'Claude' tidak ditemukan:\n{}", rect_text(&buf, a_band))
                    });
                    if cy >= ab.y {
                        assert!(
                            cx0 >= ab.x && cx1 <= ab.right(),
                            "{ctx}: label 'Claude' di luar bubble AI"
                        );
                    } else {
                        assert!(
                            cx0.saturating_sub(hist.x) <= 2,
                            "{ctx}: label 'Claude' harus rata kiri dengan bubble AI"
                        );
                    }

                    // Jawaban AI tidak bold; jawaban error tetap kemerahan.
                    for x in ax0..ax1 {
                        let cell = &buf[(x, ay)];
                        if cell.symbol() != " " {
                            assert!(
                                !cell_mod(cell).contains(Modifier::BOLD) && !cell_mod(cell).contains(Modifier::DIM),
                                "{ctx}: teks jawaban AI '{a_text}' tidak boleh BOLD/DIM, dapat {:?}",
                                cell.style()
                            );
                            if !ok {
                                assert!(
                                    is_reddish(cell_fg(cell)),
                                    "{ctx}: jawaban error harus kemerahan, dapat {:?}",
                                    cell_fg(cell)
                                );
                            }
                        }
                    }
                }

                // Teks panjang terbungkus rapi di dalam bubble tanpa terpotong.
                let long_q =
                    "alpha01 bravo02 charlie03 delta04 echo05 foxtrot06 golf07 hotel08 india09 juliet10 kilo11 lima12";
                let long_a = "satu01 dua02 tiga03 empat04 lima05 enam06 tujuh07 delapan08 sembilan09 sepuluh10 sebelas11 duabelas12";
                app.chat = vec![ai::Turn {
                    item: "Cache1".into(),
                    question: long_q.into(),
                    answer: long_a.into(),
                    ok: true,
                }];
                let buf_long = render_frame_sized(&app, width, 40).0;
                let hist_long = inner_rect(find_box_outer(&buf_long, "Claude chat").expect("panel chat harus ada"));

                let (ub_long, (uq0_y, _, _)) = find_bubble_box(&buf_long, hist_long, "alpha01", &ctx);
                let (ab_long, (aa0_y, _, _)) = find_bubble_box(&buf_long, hist_long, "satu01", &ctx);
                assert_bubble_aligned(ub_long, hist_long, true, &ctx);
                assert_bubble_aligned(ab_long, hist_long, false, &ctx);

                let ub_in = inner_rect(ub_long);
                let ab_in = inner_rect(ab_long);
                let (uql_y, _, _) = find_text_span(&buf_long, ub_in, "lima12").unwrap_or_else(|| {
                    panic!(
                        "{ctx}: akhir pertanyaan panjang terpotong:\n{}",
                        rect_text(&buf_long, ub_in)
                    )
                });
                let (aal_y, _, _) = find_text_span(&buf_long, ab_in, "duabelas12").unwrap_or_else(|| {
                    panic!(
                        "{ctx}: akhir jawaban panjang terpotong:\n{}",
                        rect_text(&buf_long, ab_in)
                    )
                });
                assert!(
                    uql_y > uq0_y,
                    "{ctx}: pertanyaan panjang harus terbungkus ke lebih dari 1 baris"
                );
                assert!(
                    aal_y > aa0_y,
                    "{ctx}: jawaban panjang harus terbungkus ke lebih dari 1 baris"
                );

                let u_inner_text = rect_text(&buf_long, ub_in);
                for word in long_q.split_whitespace() {
                    assert!(
                        u_inner_text.contains(word),
                        "{ctx}: kata pertanyaan '{word}' hilang/terpotong dari bubble:\n{u_inner_text}"
                    );
                }
                let a_inner_text = rect_text(&buf_long, ab_in);
                for word in long_a.split_whitespace() {
                    assert!(
                        a_inner_text.contains(word),
                        "{ctx}: kata jawaban '{word}' hilang/terpotong dari bubble:\n{a_inner_text}"
                    );
                }
            }
        }
    }

    #[test]
    fn chat_bubbles_scroll_and_pending_animates_in_left_bubble() {
        for width in CONTRAST_WIDTHS {
            let ctx = format!("chat bubbles scroll+pending width={width}");
            let mut app = chat_panel_app(&format!("bubbles-scroll-{width}"));
            let _ = open_chat_at(&mut app, width, 30);

            app.chat = (0..12)
                .map(|i| ai::Turn {
                    item: format!("Item{i:02}"),
                    question: format!("Tanya-{i:02}"),
                    answer: format!("Jawab-{i:02}"),
                    ok: true,
                })
                .collect();

            let hist_text = |app: &App| {
                let buf = render_frame_sized(app, width, 30).0;
                rect_text(&buf, inner_rect(find_box_outer(&buf, "Claude chat").unwrap()))
            };

            let bottom_text = hist_text(&app);
            assert!(
                bottom_text.contains("Jawab-11") && !bottom_text.contains("Tanya-00"),
                "{ctx}: posisi awal harus menampilkan pesan terbaru:\n{bottom_text}"
            );

            for _ in 0..250 {
                app.on_key(press(KeyCode::Up));
            }
            let top_text = hist_text(&app);
            assert!(
                top_text.contains("Tanya-00") && !top_text.contains("Jawab-11"),
                "{ctx}: gulir Up harus mencapai pesan terlama:\n{top_text}"
            );

            for _ in 0..250 {
                app.on_key(press(KeyCode::Down));
            }
            let back_text = hist_text(&app);
            assert!(
                back_text.contains("Jawab-11") && !back_text.contains("Tanya-00"),
                "{ctx}: gulir Down harus kembali ke pesan terbaru:\n{back_text}"
            );

            // Pending: bubble AI di KIRI menampilkan 'Claude sedang menjawab...' + titik animasi.
            app.chat.clear();
            let (tx, rx) = channel::<Result<String, String>>();
            app.pending = Some(("Cache1".into(), "Apakah aman?".into(), rx));

            let mut seen = BTreeSet::new();
            for step in 0..=24 {
                if step > 0 {
                    app.tick();
                }
                assert!(
                    app.pending.is_some(),
                    "{ctx}: pending harus tetap aktif saat sender hidup"
                );
                let buf = render_frame_sized(&app, width, 30).0;
                let hist = inner_rect(find_box_outer(&buf, "Claude chat").expect("panel chat harus ada"));
                let (ub, _) = find_bubble_box(&buf, hist, "Apakah aman?", &ctx);
                let (pb, _) = find_bubble_box(&buf, hist, "Claude is answering...", &ctx);
                if step == 0 {
                    assert!(
                        ub.bottom() <= pb.y,
                        "{ctx}: bubble pengguna harus di atas bubble pending"
                    );
                    assert_bubble_aligned(ub, hist, true, &ctx);
                    assert_bubble_aligned(pb, hist, false, &ctx);
                    assert_ne!(
                        cell_fg(&buf[(ub.x, ub.y)]),
                        cell_fg(&buf[(pb.x, pb.y)]),
                        "{ctx}: warna border bubble pengguna dan pending AI harus berbeda"
                    );
                }
                seen.insert(rect_text(&buf, inner_rect(pb)));
            }
            drop(tx);

            assert!(
                seen.len() >= 2,
                "{ctx}: animasi titik pada bubble pending harus berubah setelah beberapa app.tick(), dapat: {seen:?}"
            );
            let has_dots = seen.iter().any(|s| {
                s.replacen("Claude is answering...", "", 1)
                    .chars()
                    .any(|c| matches!(c, '.' | '•' | '·' | '●' | '○' | '…' | '\u{2800}'..='\u{28FF}'))
            });
            assert!(
                has_dots,
                "{ctx}: bubble pending harus memuat titik animasi selain 'Claude is answering...', dapat: {seen:?}"
            );
        }
    }

    #[test]
    fn narrow_footer_fully_visible_left_aligned_and_uncovered_with_chat_open() {
        for width in [60u16, 80u16, 99u16] {
            for height in [24u16, 30u16] {
                let ctx = format!("narrow footer width={width} height={height}");
                let mut app = chat_panel_app(&format!("narrow-ftr-{width}-{height}"));
                let _ = open_chat_at(&mut app, width, height);
                let (buf, areas) = render_frame_sized(&app, width, height);

                let footer = footer_rect(&buf, &areas);
                assert!(
                    footer.height >= 1 && footer.bottom() == height,
                    "{ctx}: footer harus di baris paling bawah (footer={footer:?}, height={height})"
                );
                let chat_area = areas
                    .chat
                    .unwrap_or_else(|| panic!("{ctx}: area chat harus ada saat chat terbuka"));
                assert!(
                    chat_area.bottom() <= footer.y,
                    "{ctx}: tampilan chat ({chat_area:?}) tidak boleh menutupi footer ({footer:?})"
                );

                let spans =
                    assert_key_hint_pairs(&buf, footer, &[("Esc", "Close chat"), ("Ctrl+Q", "Quit")], false, &ctx);
                let rows: BTreeSet<u16> = spans.iter().map(|s| s.y).collect();
                assert!(!rows.is_empty());
                for y in rows {
                    let min_x = spans.iter().filter(|s| s.y == y).map(|s| s.start).min().unwrap();
                    assert_eq!(
                        min_x,
                        footer.x,
                        "{ctx}: hint footer pada baris {y} harus dimulai dari kiri (x=0), dapat x={min_x}:\n{}",
                        rect_text(&buf, footer)
                    );
                }
                for y in footer.y..footer.bottom() {
                    for x in footer.x..footer.right() {
                        let sym = buf[(x, y)].symbol();
                        assert!(
                            !HORIZONTAL_BORDER_GLYPHS.contains(&sym) && !matches!(sym, "│" | "┃"),
                            "{ctx}: footer tidak boleh tertimpa border chat ('{sym}' di ({x},{y})):\n{}",
                            rect_text(&buf, footer)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn select_safe_toggles_active_category_aman_preserving_cek_and_other_categories() {
        let mut app = toggle_app("toggle-select-safe");
        let ids = |xs: &[&str]| xs.iter().map(|s| (*s).to_string()).collect::<BTreeSet<_>>();

        // Fokus kategori Android (indeks 1); sebagian AMAN terpilih + CEK DULU + kategori lain.
        app.set_category(1);
        assert_eq!(app.categories()[app.category], "Android");
        app.selected = ids(&["android-a1", "android-c1", "paket-a1", "paket-c1"]);

        let header_line = |buf: &ratatui::buffer::Buffer| {
            rect_text(
                buf,
                ratatui::layout::Rect {
                    x: 0,
                    y: 0,
                    width: buf.area.width,
                    height: 1,
                },
            )
        };

        let (buf0, areas0) = render_frame_sized(&app, 130, 30);
        assert!(
            header_line(&buf0).contains(&format!(
                "selected {}",
                scan::human(1_048_576 + 524_288 + 4_194_304 + 1_048_576)
            )),
            "header harus menampilkan ukuran dipilih awal:\n{}",
            header_line(&buf0)
        );
        assert_footer_pairs(
            &buf0,
            footer_rect(&buf0, &areas0),
            &[("Ctrl+A", "Select all safe")],
            "sebagian SAFE terpilih",
        );

        // Ctrl+A saat baru sebagian SAFE terpilih -> pilih semua SAFE di kategori aktif.
        app.on_key(ctrl('a'));
        assert_eq!(
            app.selected,
            ids(&["android-a1", "android-a2", "android-c1", "paket-a1", "paket-c1"])
        );
        let (buf1, areas1) = render_frame_sized(&app, 130, 30);
        assert!(
            header_line(&buf1).contains(&format!(
                "selected {}",
                scan::human(1_048_576 + 2_097_152 + 524_288 + 4_194_304 + 1_048_576)
            )),
            "header harus memperbarui ukuran dipilih setelah pilih semua aman:\n{}",
            header_line(&buf1)
        );
        assert_footer_pairs(
            &buf1,
            footer_rect(&buf1, &areas1),
            &[("Ctrl+A", "Unselect safe")],
            "semua SAFE terpilih",
        );

        // Ctrl+A lagi saat semua SAFE terpilih -> batalkan hanya SAFE di kategori aktif; REVIEW & kategori lain tetap.
        app.on_key(ctrl('a'));
        assert_eq!(app.selected, ids(&["android-c1", "paket-a1", "paket-c1"]));
        let (buf2, areas2) = render_frame_sized(&app, 130, 30);
        assert!(
            header_line(&buf2).contains(&format!("selected {}", scan::human(524_288 + 4_194_304 + 1_048_576))),
            "header harus memperbarui ukuran dipilih setelah batal pilih aman:\n{}",
            header_line(&buf2)
        );
        assert_footer_pairs(
            &buf2,
            footer_rect(&buf2, &areas2),
            &[("Ctrl+A", "Select all safe")],
            "setelah batal pilih aman",
        );

        // Ctrl+A lagi (0 SAFE terpilih) -> pilih semua SAFE di kategori aktif.
        app.on_key(ctrl('a'));
        assert_eq!(
            app.selected,
            ids(&["android-a1", "android-a2", "android-c1", "paket-a1", "paket-c1"])
        );

        // Di kategori All: semua SAFE terpilih -> Ctrl+A membatalkan semua SAFE dan menjaga REVIEW.
        app.set_category(0);
        let (buf3, areas3) = render_frame_sized(&app, 130, 30);
        assert_footer_pairs(
            &buf3,
            footer_rect(&buf3, &areas3),
            &[("Ctrl+A", "Unselect safe")],
            "kategori All semua SAFE terpilih",
        );
        app.on_key(ctrl('a'));
        assert_eq!(app.selected, ids(&["android-c1", "paket-c1"]));
        let (buf4, areas4) = render_frame_sized(&app, 130, 30);
        assert!(
            header_line(&buf4).contains(&format!("selected {}", scan::human(524_288 + 1_048_576))),
            "header harus memperbarui ukuran dipilih di kategori All:\n{}",
            header_line(&buf4)
        );
        assert_footer_pairs(
            &buf4,
            footer_rect(&buf4, &areas4),
            &[("Ctrl+A", "Select all safe")],
            "kategori All setelah batal pilih aman",
        );
    }

    #[test]
    fn toggle_footer_labels_custom_keys_header_and_layout_stability() {
        let header_line = |buf: &ratatui::buffer::Buffer| {
            rect_text(
                buf,
                ratatui::layout::Rect {
                    x: 0,
                    y: 0,
                    width: buf.area.width,
                    height: 1,
                },
            )
        };

        // 1. Label dinamis default, indikator header DRY-RUN/LIVE RUN, dan ukuran dipilih.
        let mut app = toggle_app("toggle-labels");
        let (buf0, areas0) = render_frame_sized(&app, 130, 30);
        assert_footer_pairs(
            &buf0,
            footer_rect(&buf0, &areas0),
            &[
                ("Space", "Select"),
                ("Ctrl+A", "Select all safe"),
                ("Ctrl+D", "Disable dry-run"),
            ],
            "default awal",
        );
        let h0 = header_line(&buf0);
        assert!(h0.contains("DRY-RUN") && !h0.contains("LIVE RUN") && h0.contains("selected 0 B"));

        // Space memilih item -> label 'Unselect' dan ukuran dipilih diperbarui.
        app.on_key(press(KeyCode::Char(' ')));
        let (buf1, areas1) = render_frame_sized(&app, 130, 30);
        assert_footer_pairs(
            &buf1,
            footer_rect(&buf1, &areas1),
            &[("Space", "Unselect")],
            "item terpilih",
        );
        assert!(header_line(&buf1).contains(&format!("selected {}", scan::human(1_048_576))));

        // Pindah ke item belum terpilih -> kembali 'Select'.
        app.on_key(press(KeyCode::Down));
        let (buf2, areas2) = render_frame_sized(&app, 130, 30);
        assert_footer_pairs(
            &buf2,
            footer_rect(&buf2, &areas2),
            &[("Space", "Select")],
            "item belum terpilih",
        );

        // Fokus kategori -> chip Space tidak tampil; kembali ke temuan -> tampil lagi.
        app.on_key(press(KeyCode::Left));
        let (buf3, areas3) = render_frame_sized(&app, 130, 30);
        let ftr3 = footer_rect(&buf3, &areas3);
        assert!(
            !has_chip(&buf3, ftr3, "Space"),
            "chip Space harus absen saat kategori fokus:\n{}",
            rect_text(&buf3, ftr3)
        );
        app.on_key(press(KeyCode::Right));
        let (buf4, areas4) = render_frame_sized(&app, 130, 30);
        assert_footer_pairs(
            &buf4,
            footer_rect(&buf4, &areas4),
            &[("Space", "Select")],
            "kembali ke temuan",
        );

        // Dry-run toggle -> label footer berubah, indikator header tetap DRY-RUN / LIVE RUN (tanpa menjalankan clean).
        app.on_key(ctrl('d'));
        assert!(!app.dry_run);
        let (buf5, areas5) = render_frame_sized(&app, 130, 30);
        assert_footer_pairs(
            &buf5,
            footer_rect(&buf5, &areas5),
            &[("Ctrl+D", "Enable dry-run")],
            "dry-run mati",
        );
        let h5 = header_line(&buf5);
        assert!(h5.contains("LIVE RUN") && !h5.contains("DRY-RUN"));

        app.on_key(ctrl('d'));
        assert!(app.dry_run);
        let (buf6, areas6) = render_frame_sized(&app, 130, 30);
        assert_footer_pairs(
            &buf6,
            footer_rect(&buf6, &areas6),
            &[("Ctrl+D", "Disable dry-run")],
            "dry-run nyala lagi",
        );
        let h6 = header_line(&buf6);
        assert!(h6.contains("DRY-RUN") && !h6.contains("LIVE RUN"));

        // 2. Tombol kustom tercermin di perilaku maupun label footer.
        let mut custom = toggle_app("toggle-custom-keys");
        custom.cfg.keys.toggle = 'x';
        custom.cfg.keys.select_safe = 's';
        custom.cfg.keys.dry_run = 't';

        let (cb0, ca0) = render_frame_sized(&custom, 130, 30);
        assert_footer_pairs(
            &cb0,
            footer_rect(&cb0, &ca0),
            &[
                ("x", "Select"),
                ("Ctrl+S", "Select all safe"),
                ("Ctrl+T", "Disable dry-run"),
            ],
            "kustom awal",
        );
        custom.on_key(press(KeyCode::Char('x')));
        custom.on_key(ctrl('s'));
        custom.on_key(ctrl('t'));
        let (cb1, ca1) = render_frame_sized(&custom, 130, 30);
        assert_footer_pairs(
            &cb1,
            footer_rect(&cb1, &ca1),
            &[
                ("x", "Unselect"),
                ("Ctrl+S", "Unselect safe"),
                ("Ctrl+T", "Enable dry-run"),
            ],
            "kustom sesudah toggle",
        );
        custom.on_key(press(KeyCode::Left));
        let (cb2, ca2) = render_frame_sized(&custom, 130, 30);
        let cf2 = footer_rect(&cb2, &ca2);
        assert!(
            !has_chip(&cb2, cf2, "x"),
            "chip toggle kustom 'x' harus absen saat kategori fokus:\n{}",
            rect_text(&cb2, cf2)
        );
        custom.on_key(ctrl('s'));
        custom.on_key(ctrl('t'));
        assert!(custom.dry_run && custom.selected.is_empty());

        // 3. Jumlah baris footer dan ukuran panel di atasnya tetap stabil di lebar 60, 100, 130 saat semua toggle berubah.
        for width in [60u16, 100u16, 130u16] {
            let mut st = toggle_app(&format!("toggle-stable-{width}"));
            let snap = |app: &App| {
                let (buf, areas) = render_frame_sized(app, width, 30);
                (
                    footer_rect(&buf, &areas).height,
                    areas.sidebar,
                    areas.list,
                    find_box_outer(&buf, "details").expect("panel details harus ada"),
                )
            };
            let base = snap(&st);
            for (label, key) in [
                ("Spasi pilih", press(KeyCode::Char(' '))),
                ("Ctrl+A semua aman", ctrl('a')),
                ("Ctrl+D matikan dry-run", ctrl('d')),
                ("Left fokus kategori", press(KeyCode::Left)),
                ("Ctrl+A batal aman", ctrl('a')),
                ("Ctrl+D nyalakan dry-run", ctrl('d')),
                ("Right fokus temuan", press(KeyCode::Right)),
            ] {
                st.on_key(key);
                assert_eq!(
                    snap(&st),
                    base,
                    "width={width}: '{label}' tidak boleh mengubah jumlah baris footer atau ukuran panel di atasnya"
                );
            }
        }
    }

    fn alt(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }

    #[test]
    fn chat_input_cursor_movement_insert_delete_home_end_and_ctrl_ae() {
        use ratatui::layout::Position;

        let mut app = chat_panel_app("chat-cursor-edit");
        let _ = open_chat_at(&mut app, 130, 40);
        let (buf0, cur0) = render_with_cursor(&app, 130, 40);
        let in0 = inner_rect(find_input_box(&buf0));
        assert_eq!(cur0, Position::new(in0.x, in0.y));

        let pos = |app: &App| render_with_cursor(app, 130, 40).1;

        // Draf kosong: Left/Right/Backspace/Delete tidak panik dan kursor tetap di 0.
        for code in [KeyCode::Left, KeyCode::Right, KeyCode::Backspace, KeyCode::Delete] {
            app.on_key(press(code));
        }
        assert!(app.chat_input.is_empty());
        assert_eq!(pos(&app), Position::new(in0.x, in0.y));

        // Left/Right (clamped), sisip di tengah, Backspace sebelum kursor, Delete sesudah kursor.
        type_str(&mut app, "abcd");
        assert_eq!(pos(&app), Position::new(in0.x + 4, in0.y));
        for _ in 0..3 {
            app.on_key(press(KeyCode::Right));
        }
        assert_eq!(pos(&app), Position::new(in0.x + 4, in0.y));

        app.on_key(press(KeyCode::Left));
        app.on_key(press(KeyCode::Left));
        assert_eq!(pos(&app), Position::new(in0.x + 2, in0.y));

        type_str(&mut app, "XY");
        assert_eq!(app.chat_input, "abXYcd");
        let (buf_ins, cur_ins) = render_with_cursor(&app, 130, 40);
        assert_eq!(row_text(&buf_ins, in0, 0).trim_end(), "abXYcd");
        assert_eq!(cur_ins, Position::new(in0.x + 4, in0.y));

        app.on_key(press(KeyCode::Backspace));
        assert_eq!(app.chat_input, "abXcd");
        assert_eq!(pos(&app), Position::new(in0.x + 3, in0.y));

        app.on_key(press(KeyCode::Delete));
        assert_eq!(app.chat_input, "abXd");
        assert_eq!(pos(&app), Position::new(in0.x + 3, in0.y));

        for _ in 0..10 {
            app.on_key(press(KeyCode::Left));
        }
        assert_eq!(pos(&app), Position::new(in0.x, in0.y));
        app.on_key(press(KeyCode::Backspace));
        assert_eq!(app.chat_input, "abXd");
        app.on_key(press(KeyCode::Delete));
        assert_eq!(app.chat_input, "bXd");
        assert_eq!(pos(&app), Position::new(in0.x, in0.y));
        app.on_key(press(KeyCode::Char('Z')));
        assert_eq!(app.chat_input, "ZbXd");
        assert_eq!(pos(&app), Position::new(in0.x + 1, in0.y));

        // End, Delete di ujung (no-op), Home, Ctrl+E, Ctrl+A (tidak memilih temuan).
        app.on_key(press(KeyCode::End));
        assert_eq!(pos(&app), Position::new(in0.x + 4, in0.y));
        app.on_key(press(KeyCode::Delete));
        assert_eq!(app.chat_input, "ZbXd");

        app.on_key(press(KeyCode::Home));
        assert_eq!(pos(&app), Position::new(in0.x, in0.y));
        app.on_key(press(KeyCode::Char('1')));
        assert_eq!(app.chat_input, "1ZbXd");

        app.on_key(ctrl('e'));
        assert_eq!(pos(&app), Position::new(in0.x + 5, in0.y));
        app.on_key(press(KeyCode::Char('2')));
        assert_eq!(app.chat_input, "1ZbXd2");

        assert!(app.selected.is_empty());
        app.on_key(ctrl('a'));
        assert!(
            app.selected.is_empty(),
            "Ctrl+A saat chat fokus tidak boleh memilih temuan"
        );
        assert_eq!(pos(&app), Position::new(in0.x, in0.y));
        app.on_key(press(KeyCode::Char('0')));
        assert_eq!(app.chat_input, "01ZbXd2");
        assert_eq!(pos(&app), Position::new(in0.x + 1, in0.y));
    }

    #[test]
    fn chat_input_word_jump_alt_arrows_and_bf_never_inserts() {
        let mut app = chat_panel_app("chat-word-jump");
        let _ = open_chat_at(&mut app, 130, 40);
        let (buf0, _) = render_with_cursor(&app, 130, 40);
        let in0 = inner_rect(find_input_box(&buf0));
        let col = |app: &App| -> u16 {
            let (_, p) = render_with_cursor(app, 130, 40);
            assert_eq!(p.y, in0.y);
            p.x - in0.x
        };

        // Pada draf kosong, Alt+b/B/f/F/Left/Right tidak pernah menyisipkan karakter.
        for key in [
            alt(KeyCode::Char('b')),
            alt(KeyCode::Char('B')),
            KeyEvent::new(KeyCode::Char('B'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            alt(KeyCode::Char('f')),
            alt(KeyCode::Char('F')),
            KeyEvent::new(KeyCode::Char('F'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            alt(KeyCode::Left),
            alt(KeyCode::Right),
        ] {
            app.on_key(key);
        }
        assert!(app.chat_input.is_empty(), "Alt+b/f tidak boleh menyisipkan huruf");
        assert_eq!(col(&app), 0);

        // "satu dua  tiga": 0..4, 5..8, 10..14 (tanpa huruf b/f).
        type_str(&mut app, "satu dua  tiga");
        assert_eq!(col(&app), 14);

        app.on_key(alt(KeyCode::Left));
        assert_eq!(col(&app), 10);
        app.on_key(alt(KeyCode::Char('b')));
        assert_eq!(col(&app), 5);
        app.on_key(KeyEvent::new(
            KeyCode::Char('B'),
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ));
        assert_eq!(col(&app), 0);
        app.on_key(alt(KeyCode::Char('B')));
        assert_eq!(col(&app), 0);
        assert_eq!(app.chat_input, "satu dua  tiga");

        app.on_key(alt(KeyCode::Right));
        let step1 = col(&app);
        assert!(
            step1 == 4 || step1 == 5,
            "Alt+Right harus melompati 'satu', dapat {step1}"
        );
        app.on_key(alt(KeyCode::Char('f')));
        let step2 = col(&app);
        assert!(step2 == 8 || step2 == 10, "Alt+f harus melompati 'dua', dapat {step2}");
        app.on_key(KeyEvent::new(
            KeyCode::Char('F'),
            KeyModifiers::ALT | KeyModifiers::SHIFT,
        ));
        assert_eq!(col(&app), 14);
        app.on_key(alt(KeyCode::Char('F')));
        assert_eq!(col(&app), 14);
        assert_eq!(app.chat_input, "satu dua  tiga");

        // Alt+f dan Alt+F konsisten dengan Alt+Right; sisip di hasil lompatan bekerja.
        for key in [alt(KeyCode::Char('f')), alt(KeyCode::Char('F'))] {
            app.on_key(press(KeyCode::Home));
            app.on_key(key);
            assert_eq!(col(&app), step1);
        }
        assert_eq!(app.chat_input, "satu dua  tiga");

        app.on_key(press(KeyCode::End));
        app.on_key(alt(KeyCode::Left));
        app.on_key(press(KeyCode::Char('X')));
        assert_eq!(app.chat_input, "satu dua  Xtiga");
    }

    #[test]
    fn chat_input_multibyte_utf8_wide_and_emoji_cursor_columns() {
        let mut app = chat_panel_app("chat-multibyte");
        let _ = open_chat_at(&mut app, 130, 40);
        let (buf0, _) = render_with_cursor(&app, 130, 40);
        let in0 = inner_rect(find_input_box(&buf0));
        let col = |app: &App| -> u16 {
            let (_, p) = render_with_cursor(app, 130, 40);
            assert_eq!(p.y, in0.y);
            p.x - in0.x
        };
        let disp_w = |s: &str| u16::try_from(ratatui::text::Line::from(s).width()).unwrap();
        assert_eq!((disp_w("é"), disp_w("€"), disp_w("中"), disp_w("🚀")), (1, 1, 2, 2));

        // Lebar kolom tampilan: a(1) é(1) €(1) 中(2) 🚀(2) b(1) = 8 kolom.
        type_str(&mut app, "aé€中🚀b");
        assert_eq!(app.chat_input, "aé€中🚀b");
        assert_eq!(col(&app), 8);

        for expected in [7u16, 5, 3, 2, 1, 0] {
            app.on_key(press(KeyCode::Left));
            assert_eq!(col(&app), expected);
        }
        for _ in 0..3 {
            app.on_key(press(KeyCode::Right));
        }
        assert_eq!(col(&app), 3);

        app.on_key(press(KeyCode::Char('日')));
        assert_eq!(app.chat_input, "aé€日中🚀b");
        assert_eq!(col(&app), 5);

        app.on_key(press(KeyCode::Backspace));
        assert_eq!(app.chat_input, "aé€中🚀b");
        assert_eq!(col(&app), 3);

        app.on_key(press(KeyCode::Delete));
        assert_eq!(app.chat_input, "aé€🚀b");
        assert_eq!(col(&app), 3);

        app.on_key(press(KeyCode::Right));
        assert_eq!(col(&app), 5);
        app.on_key(press(KeyCode::Backspace));
        assert_eq!(app.chat_input, "aé€b");
        assert_eq!(col(&app), 3);

        // Lompat kata pada teks multi-byte (é, CJK, emoji) tidak panik dan mendarat di kolom tepat.
        app.on_key(press(KeyCode::Esc));
        let _ = open_chat_at(&mut app, 130, 40);
        type_str(&mut app, "café 日本 ok");
        assert_eq!(col(&app), 12);
        app.on_key(alt(KeyCode::Left));
        assert_eq!(col(&app), 10);
        app.on_key(alt(KeyCode::Left));
        assert_eq!(col(&app), 5);
        app.on_key(alt(KeyCode::Left));
        assert_eq!(col(&app), 0);
        app.on_key(alt(KeyCode::Right));
        let c = col(&app);
        assert!(
            c == 4 || c == 5,
            "Alt+Right melewati 'café' harus di kolom 4 atau 5, dapat {c}"
        );
        app.on_key(press(KeyCode::End));
        type_str(&mut app, " 🚀");
        assert_eq!(col(&app), 15);
        app.on_key(alt(KeyCode::Left));
        app.on_key(alt(KeyCode::Right));
        assert!(col(&app) <= 15);
    }

    #[test]
    fn chat_input_wrapped_cursor_and_scrolls_window_when_exceeding_ten_rows() {
        use ratatui::layout::Position;

        for width in [130u16, 80u16] {
            let ctx = format!("chat cursor wrap+scroll width={width}");
            let mut app = chat_panel_app(&format!("cursor-wrap-scroll-{width}"));
            let _ = open_chat_at(&mut app, width, 40);

            let (buf0, _) = render_with_cursor(&app, width, 40);
            let w = usize::from(inner_rect(find_input_box(&buf0)).width);
            assert!(w >= 20, "{ctx}: lebar kotak input terlalu sempit: {w}");

            // 1. Posisi kursor pada input terbungkus 2 baris.
            let first_line = format!("awal {}", "b".repeat(w - 10));
            type_str(&mut app, &format!("{first_line} panjang"));
            let (buf1, cur1) = render_with_cursor(&app, width, 40);
            let in1 = inner_rect(find_input_box(&buf1));
            assert_eq!(in1.height, 2, "{ctx}: kotak input harus 2 baris");
            assert_eq!(cur1, Position::new(in1.x + 7, in1.y + 1));

            for _ in 0..4 {
                app.on_key(press(KeyCode::Left));
            }
            let (buf_mid, cur_mid) = render_with_cursor(&app, width, 40);
            let in_mid = inner_rect(find_input_box(&buf_mid));
            assert_eq!(
                cur_mid,
                Position::new(in_mid.x + 3, in_mid.y + 1),
                "{ctx}: kursor di tengah 'panjang' harus di kolom 3 baris ke-2"
            );

            app.on_key(press(KeyCode::Home));
            let (buf_h, cur_h) = render_with_cursor(&app, width, 40);
            let in_h = inner_rect(find_input_box(&buf_h));
            assert_eq!(cur_h, Position::new(in_h.x, in_h.y));

            for _ in 0..4 {
                app.on_key(press(KeyCode::Right));
            }
            app.on_key(press(KeyCode::Char('X')));
            let (buf_ins, cur_ins) = render_with_cursor(&app, width, 40);
            let in_ins = inner_rect(find_input_box(&buf_ins));
            assert!(
                row_text(&buf_ins, in_ins, 0).starts_with("awalX "),
                "{ctx}: sisipan di baris 0 harus tampil:\n{}",
                rect_text(&buf_ins, in_ins)
            );
            assert_eq!(cur_ins, Position::new(in_ins.x + 5, in_ins.y));

            app.on_key(press(KeyCode::End));
            let (buf_e, cur_e) = render_with_cursor(&app, width, 40);
            let in_e = inner_rect(find_input_box(&buf_e));
            assert_eq!(cur_e, Position::new(in_e.x + 7, in_e.y + 1));

            // 2. Draf > 10 baris: jendela menggulir menjaga kursor tetap terlihat (Home menampilkan baris pertama).
            app.on_key(press(KeyCode::Esc));
            let _ = open_chat_at(&mut app, width, 40);

            let word_len = w / 2 + 2;
            let words: Vec<String> = (1..=12)
                .map(|i| format!("W{i:02}_{}", "x".repeat(word_len - 4)))
                .collect();
            for (idx, word) in words.iter().enumerate() {
                if idx > 0 {
                    app.on_key(press(KeyCode::Char(' ')));
                }
                type_str(&mut app, word);
            }

            let (buf_bot, cur_bot) = render_with_cursor(&app, width, 40);
            let in_bot = inner_rect(find_input_box(&buf_bot));
            assert_eq!(in_bot.height, 10, "{ctx}: tinggi kotak input maksimal 10 baris");
            let vis_bot = rect_text(&buf_bot, in_bot);
            assert!(!vis_bot.contains("W01_") && vis_bot.contains("W12_"));
            assert_eq!(
                cur_bot,
                Position::new(in_bot.x + u16::try_from(word_len).unwrap(), in_bot.y + 9)
            );

            app.on_key(press(KeyCode::Home));
            let (buf_top, cur_top) = render_with_cursor(&app, width, 40);
            let in_top = inner_rect(find_input_box(&buf_top));
            assert_eq!(in_top.height, 10);
            let vis_top = rect_text(&buf_top, in_top);
            assert!(
                vis_top.contains("W01_") && vis_top.contains("W02_") && !vis_top.contains("W12_"),
                "{ctx}: setelah Home baris-baris pertama harus terlihat:\n{vis_top}"
            );
            assert_eq!(row_text(&buf_top, in_top, 0).trim_end(), words[0].as_str());
            assert_eq!(cur_top, Position::new(in_top.x, in_top.y));

            app.on_key(press(KeyCode::End));
            let (buf_back, cur_back) = render_with_cursor(&app, width, 40);
            let in_back = inner_rect(find_input_box(&buf_back));
            let vis_back = rect_text(&buf_back, in_back);
            assert!(
                !vis_back.contains("W01_") && vis_back.contains("W12_"),
                "{ctx}: setelah End baris terakhir harus terlihat kembali:\n{vis_back}"
            );
            assert_eq!(
                cur_back,
                Position::new(in_back.x + u16::try_from(word_len).unwrap(), in_back.y + 9)
            );
        }
    }

    #[test]
    fn chat_input_preserves_history_scroll_clear_keys_and_resets_cursor_on_enter_or_esc() {
        use ratatui::layout::Position;

        let mut app = chat_panel_app("chat-hist-clear-reset");
        app.cfg.ai.command = "/usr/bin/false".into(); // status tidak diketahui: kirim tidak diblokir
        app.cfg.ai.share_listing = false;
        let _ = open_chat_at(&mut app, 130, 30);

        // 1. Up/Down tetap menggulir riwayat tanpa memindahkan kursor draf.
        app.chat = (0..12)
            .map(|i| ai::Turn {
                item: format!("Item{i:02}"),
                question: format!("Tanya-{i:02}"),
                answer: format!("Jawab-{i:02}"),
                ok: true,
            })
            .collect();
        type_str(&mut app, "halo dunia");
        for _ in 0..5 {
            app.on_key(press(KeyCode::Left));
        }
        let (buf0, cur0) = render_with_cursor(&app, 130, 30);
        let in0 = inner_rect(find_input_box(&buf0));
        assert_eq!(cur0, Position::new(in0.x + 5, in0.y));

        for _ in 0..250 {
            app.on_key(press(KeyCode::Up));
        }
        assert!(app.chat_scroll > 0);
        let (buf_up, cur_up) = render_with_cursor(&app, 130, 30);
        let hist_up = rect_text(&buf_up, inner_rect(find_box_outer(&buf_up, "Claude chat").unwrap()));
        assert!(hist_up.contains("Tanya-00") && !hist_up.contains("Jawab-11"));
        assert_eq!(cur_up, cur0, "Up tidak boleh menggeser kursor draf");

        for _ in 0..250 {
            app.on_key(press(KeyCode::Down));
        }
        assert_eq!(app.chat_scroll, 0);
        let (buf_down, cur_down) = render_with_cursor(&app, 130, 30);
        let hist_down = rect_text(&buf_down, inner_rect(find_box_outer(&buf_down, "Claude chat").unwrap()));
        assert!(hist_down.contains("Jawab-11") && !hist_down.contains("Tanya-00"));
        assert_eq!(cur_down, cur0, "Down tidak boleh menggeser kursor draf");

        app.on_key(press(KeyCode::Char('X')));
        assert_eq!(app.chat_input, "halo Xdunia");
        app.on_key(press(KeyCode::Backspace));
        assert_eq!(app.chat_input, "halo dunia");

        // 2. Ctrl+Delete, Ctrl+Backspace, Ctrl+H menghapus riwayat tanpa menyentuh draf/kursor.
        for (label, key) in [
            ("Ctrl+Delete", KeyEvent::new(KeyCode::Delete, KeyModifiers::CONTROL)),
            (
                "Ctrl+Backspace",
                KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL),
            ),
            ("Ctrl+H", ctrl('h')),
        ] {
            app.chat = vec![ai::Turn {
                item: "Cache1".into(),
                question: "Lama?".into(),
                answer: "Ya.".into(),
                ok: true,
            }];
            let (_tx, rx) = channel::<Result<String, String>>();
            app.pending = Some(("Cache1".into(), "Menunggu?".into(), rx));

            app.on_key(key);
            assert!(app.chat.is_empty(), "{label} harus menghapus riwayat");
            assert!(app.pending.is_none(), "{label} harus membatalkan pending");
            assert_eq!(app.chat_input, "halo dunia", "{label} tidak boleh menyentuh draf");
            let (buf_after, cur_after) = render_with_cursor(&app, 130, 30);
            let in_after = inner_rect(find_input_box(&buf_after));
            assert_eq!(cur_after, Position::new(in_after.x + 5, in_after.y));
        }

        // 3. Enter mengirim seluruh teks dari posisi kursor mana pun, lalu reset draf & kursor ke 0.
        app.on_key(press(KeyCode::Enter));
        assert_eq!(
            app.pending.as_ref().map(|(_, q, _)| q.as_str()),
            Some("halo dunia"),
            "Enter dari tengah draf harus mengirim seluruh teks"
        );
        assert!(app.chat_input.is_empty());
        let (buf_sent, cur_sent) = render_with_cursor(&app, 130, 30);
        let in_sent = inner_rect(find_input_box(&buf_sent));
        assert_eq!(cur_sent, Position::new(in_sent.x, in_sent.y));

        app.pending = None;
        type_str(&mut app, "pertanyaan utuh");
        app.on_key(press(KeyCode::Home));
        app.on_key(press(KeyCode::Enter));
        assert_eq!(
            app.pending.as_ref().map(|(_, q, _)| q.as_str()),
            Some("pertanyaan utuh"),
            "Enter dari Home harus mengirim seluruh teks"
        );
        assert!(app.chat_input.is_empty());
        let (buf_sent2, cur_sent2) = render_with_cursor(&app, 130, 30);
        let in_sent2 = inner_rect(find_input_box(&buf_sent2));
        assert_eq!(cur_sent2, Position::new(in_sent2.x, in_sent2.y));

        // 4. Esc + buka kembali mengosongkan draf dan mereset kursor ke 0.
        type_str(&mut app, "draf baru");
        for _ in 0..4 {
            app.on_key(press(KeyCode::Left));
        }
        app.on_key(press(KeyCode::Esc));
        assert!(app.chat_input.is_empty());
        let _ = open_chat_at(&mut app, 130, 30);
        assert!(app.chat_input.is_empty());
        let (buf_reopen, cur_reopen) = render_with_cursor(&app, 130, 30);
        let in_reopen = inner_rect(find_input_box(&buf_reopen));
        assert_eq!(cur_reopen, Position::new(in_reopen.x, in_reopen.y));
        type_str(&mut app, "ok");
        assert_eq!(app.chat_input, "ok");
        let (_, cur_ok) = render_with_cursor(&app, 130, 30);
        assert_eq!(cur_ok, Position::new(in_reopen.x + 2, in_reopen.y));
    }

    #[test]
    fn chat_panel_hints_include_platform_word_jump_chip() {
        let (expected_key, other_key) = if cfg!(target_os = "macos") {
            ("Option+←/→", "Alt+←/→")
        } else {
            ("Alt+←/→", "Option+←/→")
        };

        for width in [130u16, 80u16] {
            let ctx = format!("chat word-jump hint width={width}");
            let mut app = chat_panel_app(&format!("chat-hint-word-{width}"));
            let _ = open_chat_at(&mut app, width, 30);
            let (buf, areas) = render_frame_sized(&app, width, 30);
            let chat_area = areas.chat.expect("area chat harus ada");
            let input_box = find_input_box(&buf);
            let hints_rect = ratatui::layout::Rect {
                x: chat_area.x,
                y: input_box.bottom(),
                width: chat_area.width,
                height: chat_area.bottom().saturating_sub(input_box.bottom()),
            };

            assert_key_hint_pairs(&buf, hints_rect, &[(expected_key, "Jump word")], false, &ctx);
            let text = rect_text(&buf, hints_rect);
            assert!(
                !text.contains(other_key),
                "{ctx}: hint tidak boleh memuat '{other_key}':\n{text}"
            );
        }
    }

    const GIB: u64 = 1024 * 1024 * 1024;
    const BAR_FILLED: [&str; 9] = ["█", "▓", "▆", "▇", "■", "▰", "━", "#", "="];
    const BAR_EMPTY: [&str; 8] = ["░", "▒", "▁", "─", "□", "▱", "-", "·"];

    fn header_rect(buf: &ratatui::buffer::Buffer, areas: &crate::ui::Areas) -> ratatui::layout::Rect {
        ratatui::layout::Rect {
            x: 0,
            y: 0,
            width: buf.area.width,
            height: areas.sidebar.y,
        }
    }

    fn disk_row_text(buf: &ratatui::buffer::Buffer, areas: &crate::ui::Areas, ctx: &str) -> String {
        let header = header_rect(buf, areas);
        assert!(
            header.height >= 2,
            "{ctx}: area header harus punya baris kedua untuk info disk (header.height={}):\n{}",
            header.height,
            rect_text(buf, buf.area)
        );
        assert!(
            areas.list.y >= 2,
            "{ctx}: panel temuan tidak boleh menimpa baris disk (list.y={})",
            areas.list.y
        );
        row_text(buf, header, 1)
    }

    fn level_colors(app: &App, width: u16, height: u16) -> (ratatui::style::Color, ratatui::style::Color) {
        let (buf, areas) = render_frame_sized(app, width, height);
        let (cy, cx0, _) = find_text_span(&buf, areas.list, "REVIEW").unwrap_or_else(|| {
            panic!(
                "label REVIEW tidak ditemukan di daftar temuan:\n{}",
                rect_text(&buf, areas.list)
            )
        });
        let (ny, nx0, _) = find_text_span(&buf, areas.list, "KEEP").unwrap_or_else(|| {
            panic!(
                "label KEEP tidak ditemukan di daftar temuan:\n{}",
                rect_text(&buf, areas.list)
            )
        });
        let check = cell_fg(&buf[(cx0, cy)]);
        let never = cell_fg(&buf[(nx0, ny)]);
        assert_ne!(check, never, "warna tema check dan never harus berbeda");
        (check, never)
    }

    fn find_disk_bar_cells(buf: &ratatui::buffer::Buffer, y: u16, width: u16) -> (Vec<u16>, Vec<u16>) {
        use ratatui::style::Color;

        let is_filled = |x: u16| -> bool {
            let cell = &buf[(x, y)];
            BAR_FILLED.contains(&cell.symbol()) || (cell.symbol() == " " && cell_bg(cell) != Color::Reset)
        };
        let is_empty = |x: u16| -> bool { BAR_EMPTY.contains(&buf[(x, y)].symbol()) };

        let mut best: Option<(u16, u16)> = None;
        let mut x = 0u16;
        while x < width {
            if is_filled(x) || is_empty(x) {
                let start = x;
                while x < width && (is_filled(x) || is_empty(x)) {
                    x += 1;
                }
                if best.is_none_or(|(bs, be)| x - start > be - bs) {
                    best = Some((start, x));
                }
            } else {
                x += 1;
            }
        }

        if let Some((s, e)) = best {
            if e - s >= 4 {
                let filled: Vec<u16> = (s..e).filter(|&cx| is_filled(cx)).collect();
                let empty: Vec<u16> = (s..e).filter(|&cx| !is_filled(cx)).collect();
                return (filled, empty);
            }
        }

        for lx in 0..width {
            if buf[(lx, y)].symbol() != "[" {
                continue;
            }
            if let Some(rx) = ((lx + 5)..width).find(|&cx| buf[(cx, y)].symbol() == "]") {
                let inner = (lx + 1)..rx;
                let all_bar_or_space = inner
                    .clone()
                    .all(|cx| is_filled(cx) || is_empty(cx) || buf[(cx, y)].symbol() == " ");
                let any_bar = inner.clone().any(|cx| is_filled(cx) || is_empty(cx));
                if all_bar_or_space && any_bar {
                    let filled: Vec<u16> = inner.clone().filter(|&cx| is_filled(cx)).collect();
                    let empty: Vec<u16> = inner.filter(|&cx| !is_filled(cx)).collect();
                    return (filled, empty);
                }
            }
        }

        (Vec::new(), Vec::new())
    }

    fn settle_disk(app: &mut App) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            app.tick();
            if app.scanning.is_none() && app.disk.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn header_shows_disk_second_line_with_bar_percent_used_total_and_free() {
        let mut app = toggle_app("disk-header-line");
        let total = 500 * GIB;
        let free = 200 * GIB;
        let used = total - free;
        app.disk = Some(Disk { total, free });

        let (buf, areas) = render_frame_sized(&app, 130, 30);
        let header = header_rect(&buf, &areas);
        let row0 = row_text(&buf, header, 0);
        assert!(row0.contains("Sapu Jagat") && row0.contains("DRY-RUN"));

        let disk_line = disk_row_text(&buf, &areas, "header disk 60%");
        let used_s = scan::human(used);
        let total_s = scan::human(total);
        let free_s = scan::human(free);

        assert!(
            disk_line.contains("disk"),
            "baris kedua header harus memuat 'disk':\n{disk_line}"
        );
        assert!(
            disk_line.contains("60%"),
            "baris disk harus menampilkan persentase terpakai '60%':\n{disk_line}"
        );
        assert!(
            disk_line.contains(&format!("{used_s} / {total_s}")) || disk_line.contains(&format!("{used_s}/{total_s}")),
            "baris disk harus menampilkan '{used_s} / {total_s}':\n{disk_line}"
        );
        assert!(
            disk_line.contains(&format!("free {free_s}")),
            "baris disk harus menampilkan 'free {free_s}':\n{disk_line}"
        );

        let (filled_60, empty_60) = find_disk_bar_cells(&buf, 1, buf.area.width);
        let bar_len = filled_60.len() + empty_60.len();
        assert!(
            bar_len >= 4 && !filled_60.is_empty() && !empty_60.is_empty(),
            "baris disk 60% harus menampilkan bar kecil terisi sebagian (filled={}, empty={}):\n{disk_line}",
            filled_60.len(),
            empty_60.len()
        );

        // Naikkan pemakaian ke 85%: nilai terpakai, sisa, persentase, dan panjang isi bar ikut bertambah.
        let total2 = 1000 * GIB;
        let free2 = 150 * GIB;
        let used2 = total2 - free2;
        app.disk = Some(Disk {
            total: total2,
            free: free2,
        });
        let (buf2, areas2) = render_frame_sized(&app, 130, 30);
        let disk_line2 = disk_row_text(&buf2, &areas2, "header disk 85%");
        let used2_s = scan::human(used2);
        let total2_s = scan::human(total2);
        let free2_s = scan::human(free2);
        assert!(disk_line2.contains("85%"), "harus menampilkan 85%:\n{disk_line2}");
        assert!(
            disk_line2.contains(&format!("{used2_s} / {total2_s}"))
                || disk_line2.contains(&format!("{used2_s}/{total2_s}")),
            "harus menampilkan '{used2_s} / {total2_s}':\n{disk_line2}"
        );
        assert!(
            disk_line2.contains(&format!("free {free2_s}")),
            "harus menampilkan 'free {free2_s}':\n{disk_line2}"
        );
        let (filled_85, _) = find_disk_bar_cells(&buf2, 1, buf2.area.width);
        assert!(
            filled_85.len() > filled_60.len(),
            "bar pada 85% ({}) harus lebih penuh dari 60% ({}):\n{disk_line2}",
            filled_85.len(),
            filled_60.len()
        );
    }

    #[test]
    fn disk_bar_and_percentage_color_follows_thresholds_across_all_theme_presets() {
        for preset in CONTRAST_PRESETS {
            let mut app = toggle_app(&format!("disk-color-{preset}"));
            app.cfg.theme.preset = preset.into();
            let (check, never) = level_colors(&app, 130, 30);

            for (used_pct, expected_label, expected_color) in [
                (60u64, "60%", None),
                (79u64, "79%", None),
                (80u64, "80%", Some(check)),
                (89u64, "89%", Some(check)),
                (90u64, "90%", Some(never)),
                (95u64, "95%", Some(never)),
            ] {
                app.disk = Some(Disk {
                    total: 100 * GIB,
                    free: (100 - used_pct) * GIB,
                });
                let (buf, areas) = render_frame_sized(&app, 130, 30);
                let ctx = format!("disk color preset={preset} used={used_pct}%");
                let disk_line = disk_row_text(&buf, &areas, &ctx);
                let row_rect = ratatui::layout::Rect {
                    x: 0,
                    y: 1,
                    width: buf.area.width,
                    height: 1,
                };

                let (filled, _) = find_disk_bar_cells(&buf, 1, buf.area.width);
                assert!(
                    !filled.is_empty(),
                    "{ctx}: baris disk harus menampilkan bar terisi:\n{disk_line}"
                );

                let (py, px0, px1) = find_text_span(&buf, row_rect, expected_label)
                    .unwrap_or_else(|| panic!("{ctx}: persentase '{expected_label}' tidak ditemukan:\n{disk_line}"));

                match expected_color {
                    None => {
                        for x in filled {
                            let cell = &buf[(x, 1)];
                            let fg = cell_fg(cell);
                            let bg = cell_bg(cell);
                            assert_ne!(
                                fg, check,
                                "{ctx}: bar di bawah 80% tidak boleh memakai warna check ({check:?})"
                            );
                            assert_ne!(
                                fg, never,
                                "{ctx}: bar di bawah 80% tidak boleh memakai warna never ({never:?})"
                            );
                            assert_ne!(
                                bg, check,
                                "{ctx}: latar bar di bawah 80% tidak boleh memakai warna check ({check:?})"
                            );
                            assert_ne!(
                                bg, never,
                                "{ctx}: latar bar di bawah 80% tidak boleh memakai warna never ({never:?})"
                            );
                        }
                        for x in px0..px1 {
                            let cell = &buf[(x, py)];
                            let fg = cell_fg(cell);
                            let bg = cell_bg(cell);
                            assert_ne!(
                                fg, check,
                                "{ctx}: persentase di bawah 80% tidak boleh memakai warna check ({check:?})"
                            );
                            assert_ne!(
                                fg, never,
                                "{ctx}: persentase di bawah 80% tidak boleh memakai warna never ({never:?})"
                            );
                            assert_ne!(
                                bg, check,
                                "{ctx}: latar persentase di bawah 80% tidak boleh memakai warna check ({check:?})"
                            );
                            assert_ne!(
                                bg, never,
                                "{ctx}: latar persentase di bawah 80% tidak boleh memakai warna never ({never:?})"
                            );
                        }
                    }
                    Some(want) => {
                        let forbidden = if want == check { never } else { check };
                        for x in filled {
                            let cell = &buf[(x, 1)];
                            let fg = cell_fg(cell);
                            let bg = cell_bg(cell);
                            assert!(
                                fg == want || bg == want,
                                "{ctx}: sel bar di x={x} harus memakai warna {want:?}, dapat fg={fg:?} bg={bg:?}"
                            );
                            assert_ne!(
                                fg, forbidden,
                                "{ctx}: sel bar di x={x} tidak boleh memakai warna {forbidden:?}"
                            );
                            assert_ne!(
                                bg, forbidden,
                                "{ctx}: latar sel bar di x={x} tidak boleh memakai warna {forbidden:?}"
                            );
                        }
                        for x in px0..px1 {
                            let cell = &buf[(x, py)];
                            let fg = cell_fg(cell);
                            assert_eq!(
                                fg, want,
                                "{ctx}: persentase '{expected_label}' di x={x} harus memakai warna {want:?}, dapat {fg:?}"
                            );
                            assert_ne!(
                                fg, forbidden,
                                "{ctx}: persentase '{expected_label}' tidak boleh memakai warna {forbidden:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn disk_line_shortens_without_mid_value_clipping_across_widths() {
        let mut app = toggle_app("disk-widths");
        let total = 500 * GIB;
        let free = 200 * GIB;
        let used = total - free;
        let used_s = scan::human(used);
        let total_s = scan::human(total);
        let free_s = scan::human(free);
        let free_label = format!("free {free_s}");
        let ratio_spaced = format!("{used_s} / {total_s}");
        let ratio_tight = format!("{used_s}/{total_s}");
        app.disk = Some(Disk { total, free });

        let (buf_wide, areas_wide) = render_frame_sized(&app, 130, 30);
        let wide_line = disk_row_text(&buf_wide, &areas_wide, "disk widths baseline 130");
        let wide_len = wide_line.trim_end().chars().count();

        for width in [44u16, 60, 80, 100, 130] {
            let ctx = format!("disk line width={width}");
            let (buf, areas) = render_frame_sized(&app, width, 30);
            let disk_line = disk_row_text(&buf, &areas, &ctx);
            let trimmed = disk_line.trim_end();

            assert!(
                trimmed.contains("disk"),
                "{ctx}: baris disk harus memuat label 'disk':\n{disk_line}"
            );
            assert!(
                trimmed.contains("60%"),
                "{ctx}: persentase '60%' harus tetap terbaca utuh:\n{disk_line}"
            );
            assert!(
                trimmed.contains(free_label.as_str()),
                "{ctx}: ruang kosong '{free_label}' harus tetap terbaca utuh:\n{disk_line}"
            );

            let has_ratio_fragment = trimmed.contains("300") || trimmed.contains("500") || trimmed.contains('/');
            if has_ratio_fragment {
                assert!(
                    trimmed.contains(ratio_spaced.as_str()) || trimmed.contains(ratio_tight.as_str()),
                    "{ctx}: nilai used/total terpotong di tengah (diharapkan '{ratio_spaced}'):\n{disk_line}"
                );
            }

            if trimmed.chars().count() == usize::from(width) {
                let last_token = trimmed.split_whitespace().last().unwrap_or("");
                let ends_cleanly = matches!(last_token, "GB" | "TB" | "MB" | "KB" | "B" | "60%")
                    || last_token.ends_with('%')
                    || last_token.ends_with(']')
                    || BAR_FILLED
                        .iter()
                        .chain(BAR_EMPTY.iter())
                        .any(|&g| last_token.ends_with(g));
                assert!(
                    ends_cleanly,
                    "{ctx}: ujung kanan baris disk tampak terpotong di tengah nilai ('{last_token}'):\n{disk_line}"
                );
            }

            if width >= 80 {
                assert!(
                    trimmed.contains(ratio_spaced.as_str()) || trimmed.contains(ratio_tight.as_str()),
                    "{ctx}: pada lebar {width}, '{ratio_spaced}' harus tampil utuh:\n{disk_line}"
                );
                let (filled, empty) = find_disk_bar_cells(&buf, 1, buf.area.width);
                assert!(
                    !filled.is_empty() && !empty.is_empty(),
                    "{ctx}: pada lebar {width}, bar disk harus terlihat:\n{disk_line}"
                );
            }

            if width == 44 {
                assert!(
                    trimmed.chars().count() < wide_len,
                    "{ctx}: pada lebar 44 baris disk harus dipendekkan dibanding lebar 130 ({} vs {wide_len}):\n{disk_line}",
                    trimmed.chars().count()
                );
            }
        }
    }

    #[test]
    fn disk_none_shows_placeholder_without_invented_numbers() {
        let mut app = toggle_app("disk-none");
        app.disk = None;

        for width in [44u16, 80, 130] {
            let ctx = format!("disk None width={width}");
            let (buf, areas) = render_frame_sized(&app, width, 30);
            let disk_line = disk_row_text(&buf, &areas, &ctx);
            assert!(
                disk_line.contains("disk: unavailable") || disk_line.contains("disk: loading..."),
                "{ctx}: saat app.disk None harus menampilkan 'disk: unavailable' atau 'disk: loading...':\n{disk_line}"
            );
            let before_counts = disk_line
                .split_once("SAFE ")
                .map_or(disk_line.as_str(), |(before, _)| before);
            assert!(
                !before_counts.chars().any(|c| c.is_ascii_digit()),
                "{ctx}: saat app.disk None tidak boleh mengarang angka:\n{disk_line}"
            );
            assert!(
                !disk_line.contains('%'),
                "{ctx}: saat app.disk None tidak boleh menampilkan persen:\n{disk_line}"
            );
            assert!(
                !disk_line.to_lowercase().contains("free"),
                "{ctx}: saat app.disk None tidak boleh menampilkan 'free':\n{disk_line}"
            );
        }
    }

    #[test]
    fn disk_info_refreshes_on_start_and_rescan() {
        let home = fake_home("disk-refresh");
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let rescan_key = cfg.keys.rescan;

        let mut app = closed_app(cfg, home);
        settle_disk(&mut app);
        let initial = app
            .disk
            .expect("app.disk harus menjadi Some setelah App::new dan tick() pada home sementara nyata");
        assert!(initial.total > 0, "total disk awal harus > 0");

        app.disk = None;
        app.on_key(ctrl(rescan_key));
        settle_disk(&mut app);
        let refreshed = app
            .disk
            .expect("app.disk harus menjadi Some lagi setelah Ctrl+<rescan> dan tick()");
        assert!(refreshed.total > 0, "total disk setelah rescan harus > 0");
    }

    #[test]
    fn dry_run_clean_does_not_change_disk_info() {
        let home = fake_home("disk-dry-run-unchanged");
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.dry_run = true;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let clean_key = cfg.keys.clean;

        let mut app = closed_app(cfg, home.clone());
        settle_disk(&mut app);
        assert!(
            app.disk.is_some(),
            "app.disk harus terisi saat start sebelum menguji dry-run clean"
        );

        let sentinel = Disk {
            total: 777 * GIB,
            free: 333 * GIB,
        };
        app.disk = Some(sentinel);

        let brew = home.join("Library/Caches/Homebrew");
        fs::create_dir_all(&brew).unwrap();
        fs::write(brew.join("entri-00"), b"cache").unwrap();
        let rule = Rule {
            id: "uji-brew-disk".into(),
            category: "Packages".into(),
            name: "Cache Homebrew".into(),
            path: "Library/Caches/Homebrew".into(),
            level: Level::Aman,
            note: String::new(),
            busy: None,
        };
        let item = scan::scan_rule(&home, rule).unwrap();
        let id = item.rule.id.clone();
        app.items = vec![item];
        app.selected.clear();
        app.selected.insert(id);

        assert!(app.dry_run, "harus dalam mode dry-run agar tidak menghapus sungguhan");
        app.on_key(ctrl(clean_key));
        assert!(matches!(app.mode, Mode::Confirm { .. }));
        wait_confirm(&mut app);
        app.on_key(press(KeyCode::Char('y')));
        assert!(matches!(app.mode, Mode::Report(_)));

        for _ in 0..20 {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(app.scanning.is_none(), "dry-run clean tidak boleh memicu rescan");
        assert_eq!(app.disk, Some(sentinel), "dry-run clean tidak boleh mengubah app.disk");
    }

    #[cfg(unix)]
    fn fake_ask_script(home: &std::path::Path) -> (String, PathBuf) {
        let dir = home.join("_fake_claude");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let script = dir.join("claude.sh");
        let esc = |s: &str| s.replace('\'', "'\\''");
        let body = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-p\" ]; then\n\
               OUT='{out}'\n\
               n=0\n\
               if [ -f \"$OUT/count\" ]; then n=$(cat \"$OUT/count\"); fi\n\
               cat > \"$OUT/prompt.$n\"\n\
               printf '%s' \"$((n + 1))\" > \"$OUT/count\"\n\
               if [ -f \"$OUT/hold\" ]; then\n\
                 i=0\n\
                 while [ -f \"$OUT/hold\" ] && [ \"$i\" -lt 250 ]; do\n\
                   sleep 0.02\n\
                   i=$((i + 1))\n\
                 done\n\
               fi\n\
               printf 'jawaban-tes\\n'\n\
             fi\n\
             exit 0\n",
            out = esc(&out.display().to_string()),
        );
        ai::write_test_script(&script, &body);
        (script.display().to_string(), out)
    }

    #[cfg(unix)]
    fn recorded_ask_count(out: &std::path::Path) -> usize {
        fs::read_to_string(out.join("count"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    #[cfg(unix)]
    fn recorded_prompt(out: &std::path::Path, idx: usize) -> String {
        fs::read_to_string(out.join(format!("prompt.{idx}"))).unwrap()
    }

    #[cfg(unix)]
    fn wait_pending(app: &mut App) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while app.pending.is_some() && std::time::Instant::now() < deadline {
            app.tick();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(app.pending.is_none(), "pending tidak selesai dalam batas waktu");
    }

    #[cfg(unix)]
    fn wait_scan(app: &mut App) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while app.scanning.is_some() && std::time::Instant::now() < deadline {
            app.tick();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(app.scanning.is_none(), "scan tidak selesai dalam batas waktu");
    }

    #[cfg(unix)]
    fn listing_chat_app(name: &str, share_listing: bool) -> (App, PathBuf) {
        let home = fake_home(name);
        let alfa = home.join("cache-alfa");
        let beta = home.join("cache-beta");
        fs::create_dir_all(&alfa).unwrap();
        fs::create_dir_all(&beta).unwrap();
        fs::write(alfa.join("alfa-besar.bin"), vec![b'a'; 48 * 1024]).unwrap();
        fs::write(alfa.join("rahasia.jks"), vec![b'k'; 32 * 1024]).unwrap();
        fs::write(alfa.join("alfa-kecil.bin"), vec![b'b'; 16 * 1024]).unwrap();
        fs::write(beta.join("beta-satu.bin"), vec![b'c'; 32 * 1024]).unwrap();

        let (script, out) = fake_ask_script(&home);
        let mut cfg = Config::default();
        cfg.ai.enabled = true;
        cfg.ai.command = script;
        cfg.ai.share_listing = share_listing;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        cfg.rules.custom = vec![
            crate::config::Custom {
                name: "Cache Alfa".into(),
                path: "cache-alfa".into(),
                note: "Catatan alfa.".into(),
            },
            crate::config::Custom {
                name: "Cache Beta".into(),
                path: "cache-beta".into(),
                note: "Catatan beta.".into(),
            },
        ];

        let mut app = closed_app(cfg, home);
        wait_scan(&mut app);
        while app.checking.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.items.len(), 2);
        assert_eq!(app.items[0].rule.name, "Cache Alfa");
        assert_eq!(app.items[1].rule.name, "Cache Beta");
        (app, out)
    }

    #[cfg(unix)]
    #[test]
    fn chat_intro_describes_listing_only_when_share_listing_enabled() {
        let intro = |name: &str, share_listing: bool| {
            let (mut app, _) = listing_chat_app(name, share_listing);
            let buf = open_chat_at(&mut app, 130, 35);
            let box_rect = find_box_outer(&buf, "Claude chat").expect("panel chat harus ada");
            rect_text(&buf, inner_rect(box_rect))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };

        let on = intro("l-intro-on", true);
        assert!(on.contains("ask anything"), "intro chat hilang:\n{on}");
        for required in ["name", "size", "date", "largest"] {
            assert!(
                on.contains(required),
                "intro saat share_listing=true harus menyebut '{required}':\n{on}"
            );
        }
        for forbidden in ["optional", "consent", "confirm"] {
            assert!(
                !on.contains(forbidden),
                "intro saat share_listing=true tidak boleh menyebut '{forbidden}':\n{on}"
            );
        }

        let off = intro("l-intro-off", false);
        assert!(off.contains("ask anything"), "intro chat hilang:\n{off}");
        for forbidden in ["listing", "date", "largest", "optional", "consent", "confirm"] {
            assert!(
                !off.contains(forbidden),
                "intro saat share_listing=false tidak boleh menyebut '{forbidden}':\n{off}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn chat_enter_sends_immediately_with_redacted_listing_and_rebuilds_each_question() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let (mut app, out) = listing_chat_app("l-enter-send", true);
        let builds = Arc::new(AtomicUsize::new(0));
        let builds_hook = Arc::clone(&builds);
        let _guard = listing::on_build_for(app.home.clone(), move || {
            builds_hook.fetch_add(1, Ordering::SeqCst);
        });
        let _ = open_chat_at(&mut app, 130, 35);

        type_str(&mut app, "Tanya 1");
        app.on_key(press(KeyCode::Enter));
        assert!(
            app.pending.is_some(),
            "Enter harus langsung mengirim dengan app.pending terisi"
        );

        let (buf_load, areas_load) = render_frame_sized(&app, 130, 35);
        let load_text = rect_text(&buf_load, areas_load.chat.expect("area chat harus ada"));
        assert!(
            load_text.contains("Tanya 1") && load_text.contains("Claude is answering..."),
            "segera setelah Enter harus tampil bubble pengguna dan bubble loading:\n{load_text}"
        );
        for forbidden in ["Send with listing", "Send without listing", "Listing is included"] {
            assert!(
                !load_text.contains(forbidden),
                "tidak boleh ada layar persetujuan/banner '{forbidden}':\n{load_text}"
            );
        }

        wait_pending(&mut app);
        assert_eq!(recorded_ask_count(&out), 1);
        assert_eq!(builds.load(Ordering::SeqCst), 1);

        let sent1 = recorded_prompt(&out, 0);
        assert!(sent1.contains("alfa-besar.bin"), "prompt harus memuat entri:\n{sent1}");
        assert!(sent1.contains("alfa-kecil.bin"), "prompt harus memuat entri:\n{sent1}");
        assert!(
            sent1.contains("[name hidden]"),
            "keystore harus disembunyikan:\n{sent1}"
        );
        assert!(
            !sent1.contains("rahasia.jks"),
            "nama asli keystore tidak boleh bocor:\n{sent1}"
        );
        let lower1 = sent1.to_lowercase();
        assert!(
            lower1.contains("data") && lower1.contains("not instructions"),
            "blok daftar harus dilabeli data tidak dipercaya:\n{sent1}"
        );
        let lines: Vec<&str> = sent1.lines().collect();
        let last_entry_idx = lines
            .iter()
            .rposition(|l| l.contains("alfa-besar.bin") || l.contains("alfa-kecil.bin") || l.contains("[name hidden]"))
            .expect("entri harus ada di prompt");
        let q_idx = lines
            .iter()
            .position(|l| l.trim() == "QUESTION")
            .expect("QUESTION harus ada");
        assert!(last_entry_idx < q_idx);
        assert!(
            lines[(last_entry_idx + 1)..q_idx].iter().any(|l| !l.trim().is_empty()),
            "blok daftar harus ditutup delimiter jelas sebelum QUESTION:\n{sent1}"
        );

        // Ubah isi disk: pertanyaan berikutnya harus membangun ulang daftar isi.
        fs::remove_file(app.home.join("cache-alfa/alfa-besar.bin")).unwrap();

        type_str(&mut app, "Tanya 2");
        app.on_key(press(KeyCode::Enter));
        assert!(app.pending.is_some(), "pertanyaan kedua harus langsung mengirim");
        wait_pending(&mut app);
        assert_eq!(recorded_ask_count(&out), 2);
        assert_eq!(builds.load(Ordering::SeqCst), 2);
        let sent2 = recorded_prompt(&out, 1);
        assert!(
            !sent2.contains("alfa-besar.bin") && sent2.contains("alfa-kecil.bin") && sent2.contains("[name hidden]"),
            "daftar isi harus dibangun ulang tiap pertanyaan:\n{sent2}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn chat_listing_builds_off_ui_thread_so_enter_returns_immediately() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        let (mut app, out) = listing_chat_app("l-off-ui-thread", true);
        let _ = open_chat_at(&mut app, 130, 35);

        let ui_thread = thread::current().id();
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_hook = Arc::clone(&finished);
        let _guard = listing::on_build_for(app.home.clone(), move || {
            let _ = entered_tx.lock().unwrap().send(thread::current().id());
            let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_millis(500));
            finished_hook.store(true, Ordering::SeqCst);
        });

        type_str(&mut app, "Lambat?");
        app.on_key(press(KeyCode::Enter));

        assert!(
            !finished.load(Ordering::SeqCst),
            "on_key(Enter) harus kembali sebelum listing::build selesai"
        );
        assert!(app.pending.is_some(), "Enter harus langsung mengisi app.pending");

        let build_thread = entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("listing::build harus berjalan di latar belakang");
        assert_ne!(
            build_thread, ui_thread,
            "listing::build tidak boleh berjalan di thread UI"
        );

        let _ = release_tx.send(());
        wait_pending(&mut app);
        assert!(finished.load(Ordering::SeqCst));
        assert!(recorded_prompt(&out, 0).contains("alfa-besar.bin"));
    }

    #[cfg(unix)]
    #[test]
    fn chat_dim_listing_line_shows_while_loading_persists_in_history_and_omits_from_prompt() {
        use ratatui::style::Modifier;

        let (mut app, out) = listing_chat_app("l-dim-line", true);
        let (_, muted) = list_panel_colors(&app, 130, 40);
        let _ = open_chat_at(&mut app, 130, 40);

        let assert_dim_line_between = |buf: &ratatui::buffer::Buffer,
                                       hist: ratatui::layout::Rect,
                                       above: ratatui::layout::Rect,
                                       below: ratatui::layout::Rect,
                                       label: &str,
                                       ctx: &str| {
            let (dy, dx0, dx1) = find_text_span(buf, hist, label)
                .unwrap_or_else(|| panic!("{ctx}: baris '{label}' tidak ditemukan:\n{}", rect_text(buf, hist)));
            assert!(
                dy >= above.bottom() && dy < below.y,
                "{ctx}: '{label}' di y={dy} harus di bawah bubble pengguna (bottom={}) dan di atas bubble AI (y={}):\n{}",
                above.bottom(),
                below.y,
                rect_text(buf, hist)
            );
            for x in dx0..dx1 {
                let cell = &buf[(x, dy)];
                if cell.symbol() != " " {
                    let mods = cell_mod(cell);
                    assert!(
                        mods.contains(Modifier::DIM) || cell_fg(cell) == muted,
                        "{ctx}: '{label}' harus bergaya dim/muted, dapat {:?}",
                        cell.style()
                    );
                    assert!(
                        !mods.contains(Modifier::BOLD),
                        "{ctx}: '{label}' tidak boleh BOLD, dapat {:?}",
                        cell.style()
                    );
                }
            }
        };

        let hold = out.join("hold");
        fs::write(&hold, b"").unwrap();
        type_str(&mut app, "Tanya 1");
        app.on_key(press(KeyCode::Enter));
        assert!(app.pending.is_some(), "Enter harus langsung memulai loading");

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while recorded_ask_count(&out) < 1 && std::time::Instant::now() < deadline {
            app.tick();
            thread::sleep(Duration::from_millis(10));
        }
        app.tick();
        assert!(
            app.pending.is_some(),
            "masih harus dalam status loading selama hold aktif"
        );

        let (buf_load, areas_load) = render_frame_sized(&app, 130, 40);
        let chat_load = rect_text(&buf_load, areas_load.chat.expect("area chat harus ada"));
        assert!(!chat_load.contains("Listing is included"));
        let hist_load = inner_rect(find_box_outer(&buf_load, "Claude chat").expect("panel chat harus ada"));
        let (ub_load, _) = find_bubble_box(&buf_load, hist_load, "Tanya 1", "loading");
        let (pb_load, _) = find_bubble_box(&buf_load, hist_load, "Claude is answering...", "loading");
        assert_dim_line_between(
            &buf_load,
            hist_load,
            ub_load,
            pb_load,
            "+ list of 3 largest",
            "saat loading",
        );

        let _ = fs::remove_file(&hold);
        wait_pending(&mut app);

        let (buf_done, areas_done) = render_frame_sized(&app, 130, 40);
        let chat_done = rect_text(&buf_done, areas_done.chat.expect("area chat harus ada"));
        assert!(!chat_done.contains("Listing is included"));
        let hist_done = inner_rect(find_box_outer(&buf_done, "Claude chat").expect("panel chat harus ada"));
        let (ub_done, _) = find_bubble_box(&buf_done, hist_done, "Tanya 1", "selesai");
        let (ab_done, _) = find_bubble_box(&buf_done, hist_done, "jawaban-tes", "selesai");
        assert_dim_line_between(
            &buf_done,
            hist_done,
            ub_done,
            ab_done,
            "+ list of 3 largest",
            "setelah selesai",
        );

        // Giliran kedua pada item lain: baris dim giliran 1 tetap bertahan, giliran 2 punya jumlah sendiri,
        // dan baris dim tidak pernah ikut masuk ke riwayat prompt.
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Tab));
        type_str(&mut app, "Tanya 2");
        app.on_key(press(KeyCode::Enter));
        assert!(app.pending.is_some());
        wait_pending(&mut app);
        assert_eq!(recorded_ask_count(&out), 2);

        let buf_two = render_frame_sized(&app, 130, 40).0;
        let hist_two = inner_rect(find_box_outer(&buf_two, "Claude chat").expect("panel chat harus ada"));
        let hist_two_text = rect_text(&buf_two, hist_two);
        assert!(
            hist_two_text.contains("+ list of 3 largest") && hist_two_text.contains("+ list of 1 largest"),
            "baris dim kedua giliran harus bertahan di riwayat:\n{hist_two_text}"
        );

        let sent2 = recorded_prompt(&out, 1);
        assert!(sent2.contains("Tanya 1") && sent2.contains("jawaban-tes"));
        assert!(sent2.contains("beta-satu.bin"));
        assert!(
            !sent2.contains("+ list of") && !sent2.contains("largest"),
            "baris dim hanya UI dan tidak boleh masuk riwayat prompt:\n{sent2}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn chat_share_listing_false_and_empty_listing_never_send_block_or_dim_line() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        // 1. share_listing = false tidak pernah membangun maupun mengirim daftar isi.
        let (mut app, out) = listing_chat_app("l-disabled", false);
        let builds = Arc::new(AtomicUsize::new(0));
        let builds_hook = Arc::clone(&builds);
        let _guard = listing::on_build_for(app.home.clone(), move || {
            builds_hook.fetch_add(1, Ordering::SeqCst);
        });
        let _ = open_chat_at(&mut app, 130, 35);
        type_str(&mut app, "Tanya off");
        app.on_key(press(KeyCode::Enter));
        assert!(app.pending.is_some(), "share_listing=false harus langsung mengirim");
        wait_pending(&mut app);
        assert_eq!(recorded_ask_count(&out), 1);
        assert_eq!(
            builds.load(Ordering::SeqCst),
            0,
            "share_listing=false tidak boleh memanggil listing::build"
        );
        let sent_off = recorded_prompt(&out, 0);
        for forbidden in [
            "alfa-besar.bin",
            "alfa-kecil.bin",
            "rahasia.jks",
            "[name hidden]",
            "DIRECTORY LISTING",
        ] {
            assert!(
                !sent_off.contains(forbidden),
                "share_listing=false tidak boleh memuat '{forbidden}':\n{sent_off}"
            );
        }
        let (buf, areas) = render_frame_sized(&app, 130, 35);
        let text = rect_text(&buf, areas.chat.expect("area chat harus ada"));
        for forbidden in ["+ list of", "largest", "Listing is included", "Send with listing"] {
            assert!(
                !text.contains(forbidden),
                "UI tidak boleh memuat '{forbidden}':\n{text}"
            );
        }

        // 2. Item ada tapi daftar isi kosong: tidak ada blok daftar dan tidak ada baris dim.
        let (mut app_empty, out_empty) = listing_chat_app("l-empty-entries", true);
        app_empty.items[0].targets.clear();
        let _ = open_chat_at(&mut app_empty, 130, 35);
        type_str(&mut app_empty, "Kosong?");
        app_empty.on_key(press(KeyCode::Enter));
        assert!(app_empty.pending.is_some());
        wait_pending(&mut app_empty);
        assert_eq!(recorded_ask_count(&out_empty), 1);
        assert!(!recorded_prompt(&out_empty, 0).contains("DIRECTORY LISTING"));
        let (buf_e, areas_e) = render_frame_sized(&app_empty, 130, 35);
        let text_e = rect_text(&buf_e, areas_e.chat.expect("area chat harus ada"));
        assert!(!text_e.contains("+ list of") && !text_e.contains("largest"));

        // 3. Tanpa item terpilih: langsung mengirim tanpa blok daftar dan tanpa baris dim.
        let (mut app_none, out_none) = listing_chat_app("l-no-item", true);
        app_none.items.clear();
        let _ = open_chat_at(&mut app_none, 130, 35);
        type_str(&mut app_none, "Umum?");
        app_none.on_key(press(KeyCode::Enter));
        assert!(app_none.pending.is_some());
        wait_pending(&mut app_none);
        assert_eq!(recorded_ask_count(&out_none), 1);
        assert!(!recorded_prompt(&out_none, 0).contains("DIRECTORY LISTING"));
        let (buf_n, areas_n) = render_frame_sized(&app_none, 130, 35);
        let text_n = rect_text(&buf_n, areas_n.chat.expect("area chat harus ada"));
        assert!(!text_n.contains("+ list of") && !text_n.contains("largest"));
    }

    #[cfg(unix)]
    #[test]
    fn app_passes_configured_model_to_command() {
        let home = fake_home("ai-model-passthrough");
        let dir = home.join("_fake_model_claude");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let script = dir.join("claude.sh");
        let esc = |s: &str| s.replace('\'', "'\\''");
        let body = format!(
            "#!/bin/sh\n\
             for a in \"$@\"; do\n\
               if [ \"$a\" = \"auth\" ]; then\n\
                 printf '{{\"loggedIn\":true}}\\n'\n\
                 exit 0\n\
               fi\n\
             done\n\
             OUT='{out}'\n\
             n=0\n\
             if [ -f \"$OUT/count\" ]; then n=$(cat \"$OUT/count\"); fi\n\
             i=0\n\
             for a in \"$@\"; do\n\
               printf '%s' \"$a\" > \"$OUT/call.$n.arg.$i\"\n\
               i=$((i + 1))\n\
             done\n\
             printf '%s' \"$i\" > \"$OUT/call.$n.argc\"\n\
             printf '%s' \"$((n + 1))\" > \"$OUT/count\"\n\
             cat >/dev/null\n\
             printf 'ok-model\\n'\n\
             exit 0\n",
            out = esc(&out.display().to_string()),
        );
        ai::write_test_script(&script, &body);

        let read_call_args = |call: usize| -> Vec<String> {
            let argc: usize = fs::read_to_string(out.join(format!("call.{call}.argc")))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            (0..argc)
                .map(|i| fs::read_to_string(out.join(format!("call.{call}.arg.{i}"))).unwrap())
                .collect()
        };

        let mut cfg = Config::default();
        cfg.ai.enabled = true;
        cfg.ai.command = script.display().to_string();
        cfg.ai.model = "haiku".into();
        cfg.ai.share_listing = false;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();

        let mut app = closed_app(cfg, home);
        wait_scan(&mut app);
        while app.checking.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }

        let _ = open_chat_at(&mut app, 130, 35);
        type_str(&mut app, "uji model");
        app.on_key(press(KeyCode::Enter));
        wait_pending(&mut app);

        assert_eq!(app.chat.len(), 1);
        assert!(app.chat[0].ok);
        let args0 = read_call_args(0);
        assert!(
            args0.windows(2).any(|w| w[0] == "--model" && w[1] == "haiku"),
            "app harus meneruskan --model haiku ke perintah AI, dapat: {args0:?}"
        );
        assert!(
            args0.contains(&"--safe-mode".to_string())
                && args0.windows(2).any(|w| w[0] == "--setting-sources" && w[1].is_empty()),
            "argumen isolasi harus tetap ada: {args0:?}"
        );

        app.cfg.ai.model = "   ".into();
        type_str(&mut app, "uji kosong");
        app.on_key(press(KeyCode::Enter));
        wait_pending(&mut app);

        assert_eq!(app.chat.len(), 2);
        assert!(app.chat[1].ok);
        let args1 = read_call_args(1);
        assert!(
            !args1.iter().any(|a| a == "--model" || a.starts_with("--model=")),
            "model kosong/spasi tidak boleh meneruskan --model, dapat: {args1:?}"
        );
    }

    fn wait_confirm(app: &mut App) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while app.confirm_computing() && std::time::Instant::now() < deadline {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !app.confirm_computing(),
            "perhitungan konfirmasi tidak selesai dalam batas waktu"
        );
    }

    fn write_bytes(path: &std::path::Path, size: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, vec![b'x'; size]).unwrap();
    }

    fn make_rule(id: &str, category: &str, name: &str, path: &str, level: Level) -> Rule {
        Rule {
            id: id.into(),
            category: category.into(),
            name: name.into(),
            path: path.into(),
            level,
            note: format!("Catatan {name}"),
            busy: None,
        }
    }

    fn tree_base_app(home: PathBuf, items: Vec<Item>) -> App {
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let mut app = closed_app(cfg, home);
        while app.scanning.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        app.items = items;
        app.category = 0;
        app.cursor = 0;
        app.focus = Focus::Findings;
        app.selected.clear();
        app.dry_run = true;
        app
    }

    fn list_rows(buf: &ratatui::buffer::Buffer, list: ratatui::layout::Rect) -> Vec<String> {
        let inner = inner_rect(list);
        (0..inner.height)
            .map(|row| row_text(buf, inner, row))
            .filter(|line| !line.trim().is_empty())
            .collect()
    }

    fn find_list_row_y(buf: &ratatui::buffer::Buffer, list: ratatui::layout::Rect, needle: &str) -> Option<u16> {
        let inner = inner_rect(list);
        (inner.y..inner.bottom()).find(|&y| {
            let row: String = (inner.x..inner.right()).map(|x| buf[(x, y)].symbol()).collect();
            row.contains(needle)
        })
    }

    fn highlighted_list_row(buf: &ratatui::buffer::Buffer, list: ratatui::layout::Rect) -> String {
        use ratatui::style::Modifier;
        let inner = inner_rect(list);
        for y in inner.y..inner.bottom() {
            if (inner.x..inner.right()).any(|x| cell_mod(&buf[(x, y)]).contains(Modifier::REVERSED)) {
                return (inner.x..inner.right()).map(|x| buf[(x, y)].symbol()).collect();
            }
        }
        panic!("tidak ada baris tersorot di daftar temuan:\n{}", rect_text(buf, inner));
    }

    fn wait_tree_loaded(app: &mut App, width: u16, height: u16) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            app.tick();
            let (buf, areas) = render_frame_sized(app, width, height);
            let text = rect_text(&buf, inner_rect(areas.list));
            if !text.contains("scanning...") {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pemuatan anak pohon tidak selesai dalam batas waktu:\n{text}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn move_to_row(app: &mut App, needle: &str, width: u16, height: u16) {
        for dir in [KeyCode::Down, KeyCode::Up] {
            let mut prev = String::new();
            for _ in 0..80 {
                let (buf, areas) = render_frame_sized(app, width, height);
                let cur = highlighted_list_row(&buf, areas.list);
                if cur.contains(needle) {
                    return;
                }
                if cur == prev {
                    break;
                }
                prev = cur;
                app.on_key(press(dir));
            }
        }
        let (buf, areas) = render_frame_sized(app, width, height);
        panic!(
            "baris '{needle}' tidak ditemukan saat navigasi:\n{}",
            rect_text(&buf, inner_rect(areas.list))
        );
    }

    fn col_of(row: &str, needle: &str) -> usize {
        let idx = row
            .find(needle)
            .unwrap_or_else(|| panic!("'{needle}' tidak ditemukan pada baris: {row:?}"));
        row[..idx].chars().count()
    }

    fn left_click(column: u16, row: u16) -> MouseEvent {
        use ratatui::crossterm::event::{MouseButton, MouseEventKind};
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn tree_expand_collapse_hierarchy_sorting_multi_root_and_scroll() {
        // 1. Satu root: format temuan, buka/tutup dengan Enter, urut terbesar dulu,
        //    label diwarisi (termasuk .jks), indentasi bertingkat hingga kedalaman 3,
        //    dan Enter saat fokus kategori tidak membuka temuan.
        let home = fake_home("tree-basic");
        let root = home.join("Library/Caches/TestSingle");
        write_bytes(&root.join("folder-besar/dalam/daun.bin"), 96 * 1024);
        write_bytes(&root.join("file-sedang.bin"), 32 * 1024);
        write_bytes(&root.join("release.jks"), 8 * 1024);

        let dir_size = scan::human(scan::disk_usage(&root.join("folder-besar"), &mut false));
        let mid_size = scan::human(scan::disk_usage(&root.join("file-sedang.bin"), &mut false));
        let jks_size = scan::human(scan::disk_usage(&root.join("release.jks"), &mut false));

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-single",
                "Packages",
                "Cache Tunggal",
                "Library/Caches/TestSingle",
                Level::Aman,
            ),
        )
        .unwrap();
        let finding_size = scan::human(item.bytes);
        let mut app = tree_base_app(home.clone(), vec![item]);

        let (buf0, areas0) = render_frame_sized(&app, 100, 30);
        let rows0 = list_rows(&buf0, areas0.list);
        assert_eq!(rows0.len(), 1);
        assert!(
            rows0[0].contains("[ ]")
                && rows0[0].contains("SAFE")
                && rows0[0].contains(&finding_size)
                && rows0[0].contains("▸ Cache Tunggal"),
            "baris temuan tertutup harus memakai format '[ ] SAFE  <ukuran>  ▸ Nama': {:?}",
            rows0[0]
        );
        let d0_col = col_of(&rows0[0], "▸");

        // Enter saat fokus kategori tidak membuka temuan.
        app.on_key(press(KeyCode::Left));
        app.on_key(press(KeyCode::Enter));
        let (buf_cat, areas_cat) = render_frame_sized(&app, 100, 30);
        assert_eq!(list_rows(&buf_cat, areas_cat.list).len(), 1);
        app.on_key(press(KeyCode::Right));

        // Buka temuan -> anak langsung di kedalaman 1, urut terbesar dulu.
        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        let (buf1, areas1) = render_frame_sized(&app, 100, 30);
        let rows1 = list_rows(&buf1, areas1.list);
        assert!(
            rows1[0].contains("▾ Cache Tunggal"),
            "temuan terbuka harus ▾: {:?}",
            rows1
        );
        assert_eq!(rows1.len(), 4, "1 temuan + 3 entri langsung: {rows1:?}");

        let pos_dir = rows1
            .iter()
            .position(|r| r.contains("folder-besar/"))
            .expect("folder-besar/ harus tampil");
        let pos_mid = rows1
            .iter()
            .position(|r| r.contains("file-sedang.bin"))
            .expect("file-sedang.bin harus tampil");
        let pos_jks = rows1
            .iter()
            .position(|r| r.contains("release.jks"))
            .expect("release.jks harus tampil");
        assert!(
            pos_dir < pos_mid && pos_mid < pos_jks,
            "anak harus urut terbesar dulu: {rows1:?}"
        );

        for (idx, expected_size, expected_mark) in [
            (pos_dir, &dir_size, "[ ]"),
            (pos_mid, &mid_size, "[ ]"),
            (pos_jks, &jks_size, " - "),
        ] {
            let r = &rows1[idx];
            assert!(
                r.starts_with(expected_mark),
                "baris anak harus diawali '{expected_mark}': {r:?}"
            );
            assert!(
                r.contains("SAFE") && !r.contains("KEEP") && !r.contains("REVIEW"),
                "baris anak harus mewarisi label aturan (bukan label per-file): {r:?}"
            );
            assert!(
                r.contains(expected_size.as_str()),
                "baris anak harus memuat ukuran {expected_size}: {r:?}"
            );
        }
        assert!(rows1[pos_dir].contains("▸") && rows1[pos_dir].contains("folder-besar/"));
        assert!(
            !rows1[pos_mid].contains('▸')
                && !rows1[pos_mid].contains('▾')
                && !rows1[pos_mid].contains("file-sedang.bin/")
        );

        let d1_col = col_of(&rows1[pos_dir], "▸");
        assert!(
            d1_col > d0_col,
            "kedalaman 1 ({d1_col}) harus lebih menjorok dari kedalaman 0 ({d0_col})"
        );

        // Buka kedalaman 2 ('folder-besar/') lalu kedalaman 3 ('dalam/').
        move_to_row(&mut app, "folder-besar/", 100, 30);
        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        let (buf2, areas2) = render_frame_sized(&app, 100, 30);
        let rows2 = list_rows(&buf2, areas2.list);
        let r_dalam = rows2
            .iter()
            .find(|r| r.contains("dalam/"))
            .expect("dalam/ harus tampil");
        assert!(r_dalam.contains("▸"));
        let d2_col = col_of(r_dalam, "▸");
        assert!(
            d2_col > d1_col,
            "kedalaman 2 ({d2_col}) harus lebih menjorok dari kedalaman 1 ({d1_col})"
        );

        move_to_row(&mut app, "dalam/", 100, 30);
        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        let (buf3, areas3) = render_frame_sized(&app, 100, 30);
        let rows3 = list_rows(&buf3, areas3.list);
        let r_daun = rows3
            .iter()
            .find(|r| r.contains("daun.bin"))
            .expect("daun.bin harus tampil");
        assert!(!r_daun.contains('▸') && !r_daun.contains('▾'));
        let d3_col = col_of(r_daun, "daun.bin");
        assert!(
            d3_col > d2_col,
            "kedalaman 3 ({d3_col}) harus lebih menjorok dari kedalaman 2 ({d2_col})"
        );

        // Tutup kembali temuan dari baris induk.
        for _ in 0..10 {
            app.on_key(press(KeyCode::Up));
        }
        app.on_key(press(KeyCode::Enter));
        let (buf_closed, areas_closed) = render_frame_sized(&app, 100, 30);
        let rows_closed = list_rows(&buf_closed, areas_closed.list);
        assert_eq!(
            rows_closed.len(),
            1,
            "menutup temuan harus menyembunyikan semua anak: {rows_closed:?}"
        );
        assert!(rows_closed[0].contains("▸ Cache Tunggal"));

        // 2. Lebih dari satu root cocok: sisipkan node folder root di antara temuan dan entri.
        let home_multi = fake_home("tree-multi-root");
        write_bytes(&home_multi.join("Library/Caches/MultiA/a-entry.bin"), 64 * 1024);
        write_bytes(&home_multi.join("Library/Caches/MultiB/b-entry.bin"), 16 * 1024);
        let multi_item = scan::scan_rule(
            &home_multi,
            make_rule(
                "uji-multi",
                "Android",
                "Cache Multi",
                "Library/Caches/Multi*",
                Level::Cek,
            ),
        )
        .unwrap();
        assert_eq!(multi_item.roots.len(), 2);
        let mut app_multi = tree_base_app(home_multi, vec![multi_item]);

        app_multi.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app_multi, 100, 30);
        let (buf_m1, areas_m1) = render_frame_sized(&app_multi, 100, 30);
        let rows_m1 = list_rows(&buf_m1, areas_m1.list);
        let pos_ma = rows_m1
            .iter()
            .position(|r| r.contains("MultiA/"))
            .expect("node root MultiA/ harus tampil");
        let pos_mb = rows_m1
            .iter()
            .position(|r| r.contains("MultiB/"))
            .expect("node root MultiB/ harus tampil");
        assert!(pos_ma < pos_mb, "root lebih besar harus tampil lebih dulu: {rows_m1:?}");
        assert!(
            !rows_m1
                .iter()
                .any(|r| r.contains("a-entry.bin") || r.contains("b-entry.bin")),
            "entri belum boleh tampil sebelum node root dibuka: {rows_m1:?}"
        );
        assert!(rows_m1[pos_ma].contains("REVIEW") && rows_m1[pos_ma].contains("▸"));

        move_to_row(&mut app_multi, "MultiA/", 100, 30);
        app_multi.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app_multi, 100, 30);
        let (buf_m2, areas_m2) = render_frame_sized(&app_multi, 100, 30);
        let rows_m2 = list_rows(&buf_m2, areas_m2.list);
        let r_a = rows_m2
            .iter()
            .find(|r| r.contains("a-entry.bin"))
            .expect("a-entry.bin harus tampil setelah MultiA/ dibuka");
        assert!(col_of(r_a, "a-entry.bin") > col_of(&rows_m1[pos_ma], "▸"));
        assert!(!rows_m2.iter().any(|r| r.contains("b-entry.bin")));

        // 3. Tanpa batas jumlah anak (35 anak > 20) dan daftar bisa digulir sampai entri terakhir.
        let home_many = fake_home("tree-no-cap");
        let many_root = home_many.join("Library/Caches/Banyak");
        for i in 0..35usize {
            write_bytes(&many_root.join(format!("anak-{i:02}.bin")), 4096);
        }
        let many_item = scan::scan_rule(
            &home_many,
            make_rule(
                "uji-banyak",
                "Packages",
                "Cache Banyak",
                "Library/Caches/Banyak",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app_many = tree_base_app(home_many, vec![many_item]);
        app_many.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app_many, 100, 20);

        let mut seen = BTreeSet::new();
        for _ in 0..45 {
            let (buf, areas) = render_frame_sized(&app_many, 100, 20);
            let hl = highlighted_list_row(&buf, areas.list);
            for i in 0..35usize {
                let name = format!("anak-{i:02}.bin");
                if hl.contains(&name) {
                    seen.insert(name);
                }
            }
            app_many.on_key(press(KeyCode::Down));
        }
        assert_eq!(
            seen.len(),
            35,
            "semua 35 anak harus terdaftar dan bisa digulir tanpa cap, terlihat: {}",
            seen.len()
        );
    }

    #[cfg(unix)]
    #[test]
    fn tree_symlink_marked_never_followed_and_not_expandable() {
        let home = fake_home("tree-symlink");
        let outside = home.join("luar");
        write_bytes(&outside.join("raksasa.bin"), 512 * 1024);
        write_bytes(&outside.join("dalam-luar.txt"), 4096);
        let outside_size = scan::human(scan::disk_usage(&outside, &mut false));

        let root = home.join("Library/Caches/SymTest");
        write_bytes(&root.join("normal.bin"), 32 * 1024);
        std::os::unix::fs::symlink(&outside, root.join("tautan-dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("raksasa.bin"), root.join("tautan-file")).unwrap();

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-sym",
                "Packages",
                "Cache Sym",
                "Library/Caches/SymTest",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home, vec![item]);

        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        let (buf, areas) = render_frame_sized(&app, 100, 30);
        let rows = list_rows(&buf, areas.list);
        assert_eq!(rows.len(), 4, "1 temuan + normal.bin + 2 symlink: {rows:?}");

        for sym_name in ["tautan-dir", "tautan-file"] {
            let row = rows
                .iter()
                .find(|r| r.contains(sym_name))
                .unwrap_or_else(|| panic!("{sym_name} harus tampil di pohon: {rows:?}"));
            assert!(row.contains("symlink"), "{sym_name} harus ditandai 'symlink': {row:?}");
            assert!(
                !row.contains('▸') && !row.contains('▾'),
                "symlink tidak boleh expandable: {row:?}"
            );
            assert!(
                !row.contains(&outside_size),
                "ukuran symlink tidak boleh mengikuti target ({outside_size}): {row:?}"
            );
        }

        // Menekan Enter pada symlink folder maupun file tidak boleh membuka apa pun.
        for sym_name in ["tautan-dir", "tautan-file"] {
            move_to_row(&mut app, sym_name, 100, 30);
            app.on_key(press(KeyCode::Enter));
            for _ in 0..10 {
                app.tick();
                thread::sleep(Duration::from_millis(5));
            }
            let (buf_after, areas_after) = render_frame_sized(&app, 100, 30);
            let text_after = rect_text(&buf_after, inner_rect(areas_after.list));
            assert_eq!(list_rows(&buf_after, areas_after.list).len(), 4);
            assert!(
                !text_after.contains("raksasa.bin") && !text_after.contains("dalam-luar.txt"),
                "symlink tidak boleh diikuti saat Enter ditekan:\n{text_after}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn tree_background_loading_states_highlight_stability_and_rescan_clears_cache() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        let home = fake_home("tree-bg-states");
        let dir_a = home.join("Library/Caches/TreeA");
        for i in 0..5 {
            write_bytes(&dir_a.join(format!("a-{i}.bin")), 16 * 1024);
        }
        let dir_b = home.join("Library/Caches/TreeB");
        write_bytes(&dir_b.join("b-file.bin"), 16 * 1024);
        fs::create_dir_all(dir_b.join("hampa-dir")).unwrap();
        let locked_dir = dir_b.join("terkunci-dir");
        fs::create_dir_all(&locked_dir).unwrap();
        let locked_file = dir_b.join("file-0000.bin");
        write_bytes(&locked_file, 16 * 1024);

        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        cfg.rules.custom = vec![
            crate::config::Custom {
                name: "Cache A".into(),
                path: "Library/Caches/TreeA".into(),
                note: String::new(),
            },
            crate::config::Custom {
                name: "Cache B".into(),
                path: "Library/Caches/TreeB".into(),
                note: String::new(),
            },
        ];
        let rescan_key = cfg.keys.rescan;
        let mut app = closed_app(cfg, home.clone());
        wait_scan(&mut app);
        assert_eq!(app.items.len(), 2);
        assert_eq!(app.items[0].rule.name, "Cache A");
        assert_eq!(app.items[1].rule.name, "Cache B");

        // 1. Pemuatan berjalan di background thread (UI tidak terblokir), menampilkan satu baris 'memindai...',
        //    dan sorotan tetap pada 'Cache B' ketika 5 baris anak 'Cache A' muncul di atasnya.
        let ui_thread = thread::current().id();
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_hook = Arc::clone(&finished);
        let guard = on_tree_load_for(home.clone(), move || {
            let _ = entered_tx.lock().unwrap().send(thread::current().id());
            let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(2));
            finished_hook.store(true, Ordering::SeqCst);
        });

        app.on_key(press(KeyCode::Enter));
        assert!(
            !finished.load(Ordering::SeqCst),
            "Enter tidak boleh memblokir thread UI saat membaca anak pohon"
        );
        let (buf_load, areas_load) = render_frame_sized(&app, 100, 30);
        let rows_load = list_rows(&buf_load, areas_load.list);
        assert_eq!(
            rows_load.iter().filter(|r| r.contains("scanning...")).count(),
            1,
            "saat memuat harus tampil tepat satu baris 'scanning...': {rows_load:?}"
        );
        let worker_thread = entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("pembacaan anak pohon harus berjalan di thread latar belakang");
        assert_ne!(worker_thread, ui_thread, "anak pohon tidak boleh dibaca di thread UI");

        move_to_row(&mut app, "Cache B", 100, 30);
        let _ = release_tx.send(());
        drop(guard);
        wait_tree_loaded(&mut app, 100, 30);

        let (buf_loaded, areas_loaded) = render_frame_sized(&app, 100, 30);
        let rows_loaded = list_rows(&buf_loaded, areas_loaded.list);
        assert!(rows_loaded.iter().any(|r| r.contains("a-0.bin")));
        assert!(
            highlighted_list_row(&buf_loaded, areas_loaded.list).contains("Cache B"),
            "sorotan harus tetap pada 'Cache B' setelah baris di atasnya muncul, dapat: {:?}",
            highlighted_list_row(&buf_loaded, areas_loaded.list)
        );

        // 2. Folder kosong ('kosong'), folder tidak terbaca ('tidak bisa dibaca'),
        //    dan file mode 0000 tetap terdaftar tanpa membaca isinya.
        struct PermGuard(PathBuf, u32);
        impl Drop for PermGuard {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
            }
        }
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let _dir_guard = PermGuard(locked_dir.clone(), 0o755);
        fs::set_permissions(&locked_file, fs::Permissions::from_mode(0o000)).unwrap();
        let _file_guard = PermGuard(locked_file.clone(), 0o644);
        let dir_unreadable = fs::read_dir(&locked_dir).is_err();

        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        let (buf_b, areas_b) = render_frame_sized(&app, 100, 30);
        let rows_b = list_rows(&buf_b, areas_b.list);
        assert!(
            rows_b.iter().any(|r| r.contains("file-0000.bin")),
            "file 0000 harus tetap terdaftar tanpa dibaca isinya: {rows_b:?}"
        );

        move_to_row(&mut app, "hampa-dir/", 100, 30);
        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        let (buf_empty, areas_empty) = render_frame_sized(&app, 100, 30);
        assert!(
            list_rows(&buf_empty, areas_empty.list)
                .iter()
                .any(|r| r.contains("empty")),
            "folder kosong harus menampilkan baris 'empty'"
        );

        move_to_row(&mut app, "terkunci-dir/", 100, 30);
        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        let (buf_locked, areas_locked) = render_frame_sized(&app, 100, 30);
        if dir_unreadable {
            assert!(
                list_rows(&buf_locked, areas_locked.list)
                    .iter()
                    .any(|r| r.contains("unreadable")),
                "folder tidak terbaca harus menampilkan baris 'unreadable'"
            );
        }
        drop(_dir_guard);
        drop(_file_guard);

        // 3. Rescan menghapus status buka dan cache pohon.
        write_bytes(&dir_a.join("baru-setelah-rescan.bin"), 32 * 1024);
        app.on_key(ctrl(rescan_key));
        wait_scan(&mut app);

        let (buf_re, areas_re) = render_frame_sized(&app, 100, 30);
        let rows_re = list_rows(&buf_re, areas_re.list);
        assert_eq!(rows_re.len(), 2, "rescan harus menutup semua temuan: {rows_re:?}");
        assert!(rows_re[0].contains("▸ Cache A"));

        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        let (buf_reopen, areas_reopen) = render_frame_sized(&app, 100, 30);
        let text_reopen = rect_text(&buf_reopen, inner_rect(areas_reopen.list));
        assert!(
            text_reopen.contains("baru-setelah-rescan.bin"),
            "rescan harus membersihkan cache sehingga file baru muncul saat dibuka lagi:\n{text_reopen}"
        );
    }

    #[test]
    fn tree_child_space_noop_chosen_unchanged_chat_uses_owner_and_detail_wraps_200_char_path() {
        let home = fake_home("tree-child-detail");
        let dir_seg = format!("dir_satu_{}", "a".repeat(95));
        let leaf_name = format!("berkas_ujung_{}_akhir200.bin", "b".repeat(100));
        let rel_leaf = format!("Library/Caches/PanjangTest/{dir_seg}/{leaf_name}");
        let full_tilde_path = format!("~/{rel_leaf}");
        assert!(
            full_tilde_path.chars().count() >= 200,
            "path uji harus >= 200 karakter, dapat {}",
            full_tilde_path.chars().count()
        );
        let leaf_path = home.join(&rel_leaf);
        write_bytes(&leaf_path, 24 * 1024);
        let leaf_size = scan::human(scan::disk_usage(&leaf_path, &mut false));

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-panjang",
                "Packages",
                "Cache Panjang",
                "Library/Caches/PanjangTest",
                Level::Aman,
            ),
        )
        .unwrap();
        let owner_id = item.rule.id.clone();
        let targets_before = item.targets.clone();
        let mut app = tree_base_app(home.clone(), vec![item]);
        app.cfg.ai.enabled = true;

        // Buka temuan, pindah ke baris anak: Spasi memilih dan membatalkan anak tersebut.
        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        app.on_key(press(KeyCode::Down));
        assert!(app.chosen().is_empty());
        app.on_key(press(KeyCode::Char(' ')));
        let chosen_child = app.chosen();
        assert_eq!(chosen_child.len(), 1);
        assert_eq!(
            chosen_child[0].targets,
            vec![home.join("Library/Caches/PanjangTest").join(&dir_seg)],
            "Spasi pada baris anak harus memilih anak tersebut saja"
        );
        app.on_key(press(KeyCode::Char(' ')));
        assert!(app.chosen().is_empty());

        // Pilih temuan pemiliknya di baris induk, catat chosen & laporan dry-run,
        // lalu buka lebih dalam tanpa menekan Spasi: pilihan & target tidak berubah.
        app.on_key(press(KeyCode::Up));
        app.on_key(press(KeyCode::Char(' ')));
        let chosen_before = app.chosen();
        let refs_before: Vec<&Item> = chosen_before.iter().collect();
        let report_before = clean::run(&home, &refs_before, true);

        app.on_key(press(KeyCode::Down)); // dir_satu_...
        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(&mut app, 100, 30);
        app.on_key(press(KeyCode::Down)); // berkas_ujung_...
        let chosen_after = app.chosen();
        assert_eq!(chosen_after.len(), 1);
        assert_eq!(chosen_after[0].rule.id, owner_id);
        assert_eq!(
            chosen_after[0].targets, targets_before,
            "membuka pohon tidak boleh mengubah target yang akan dibersihkan"
        );
        let refs_after: Vec<&Item> = chosen_after.iter().collect();
        assert_eq!(
            clean::run(&home, &refs_after, true),
            report_before,
            "perilaku clean (dry-run) tidak boleh berubah setelah membuka pohon"
        );

        // app.current() dan chat menggunakan temuan pemilik saat sorotan di baris anak.
        assert_eq!(
            app.current().map(|i| i.rule.id.as_str()),
            Some(owner_id.as_str()),
            "app.current() pada baris anak harus mengembalikan temuan pemiliknya"
        );
        let buf_chat = open_chat_at(&mut app, 130, 30);
        assert!(
            find_box_outer(&buf_chat, "Claude chat: Cache Panjang").is_some(),
            "chat pada baris anak harus memakai judul temuan pemiliknya:\n{}",
            rect_text(&buf_chat, buf_chat.area)
        );
        app.on_key(press(KeyCode::Esc));

        // Panel 'details' pada 80x24 menampilkan label, path ~/ 200+ karakter utuh (terbungkus), dan ukuran.
        let (buf_80, areas_80) = render_frame_sized(&app, 80, 24);
        let detail_outer = find_box_outer(&buf_80, "details").unwrap_or_else(|| {
            panic!(
                "panel details harus ada pada 80x24:\n{}",
                rect_text(&buf_80, buf_80.area)
            )
        });
        let ftr_80 = footer_rect(&buf_80, &areas_80);
        assert!(
            detail_outer.bottom() <= ftr_80.y,
            "panel details ({detail_outer:?}) tidak boleh menimpa footer ({ftr_80:?})"
        );
        let detail_in = inner_rect(detail_outer);
        let detail_text = rect_text(&buf_80, detail_in);
        let compact: String = (0..detail_in.height)
            .map(|r| row_text(&buf_80, detail_in, r).trim().to_string())
            .collect();
        assert!(
            detail_text.contains("SAFE"),
            "penjelasan baris anak harus menampilkan label aturan:\n{detail_text}"
        );
        assert!(
            detail_text.contains(&leaf_size),
            "penjelasan baris anak harus menampilkan ukuran ({leaf_size}):\n{detail_text}"
        );
        assert!(
            compact.contains(&full_tilde_path),
            "penjelasan pada 80x24 harus menampilkan seluruh path ~/ ({} char) tanpa terpotong:\n{detail_text}",
            full_tilde_path.chars().count()
        );
    }

    #[test]
    fn tree_mouse_clicks_move_highlight_toggle_child_checkbox_and_toggle_marker() {
        let home = fake_home("tree-mouse");
        let root = home.join("Library/Caches/MouseTest");
        write_bytes(&root.join("sub/isi.bin"), 32 * 1024);
        write_bytes(&root.join("berkas.bin"), 8 * 1024);

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-mouse",
                "Packages",
                "Cache Mouse",
                "Library/Caches/MouseTest",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home, vec![item]);

        // Klik penanda ▸ pada baris temuan membuka pohon tanpa memilih.
        let (buf0, areas0) = render_frame_sized(&app, 100, 30);
        let fy = find_list_row_y(&buf0, areas0.list, "Cache Mouse").expect("baris temuan harus tampil");
        let list_in = inner_rect(areas0.list);
        let (my, mx, _) = find_text_span(&buf0, list_in, "▸").expect("penanda ▸ harus ada");
        assert_eq!(my, fy);

        app.on_mouse(left_click(mx, fy), &areas0);
        wait_tree_loaded(&mut app, 100, 30);
        assert!(app.chosen().is_empty(), "klik ▸ tidak boleh mengubah pilihan");

        let (buf1, areas1) = render_frame_sized(&app, 100, 30);
        let by = find_list_row_y(&buf1, areas1.list, "berkas.bin").expect("berkas.bin harus tampil setelah klik ▸");

        // Klik di area kotak centang pada baris anak: sorotan pindah ke anak dan memilih anak tersebut.
        app.on_mouse(left_click(areas1.list.x + 2, by), &areas1);
        let (buf2, areas2) = render_frame_sized(&app, 100, 30);
        assert!(highlighted_list_row(&buf2, areas2.list).contains("berkas.bin"));
        assert_eq!(
            run_fake_clean(&app).0,
            path_set([root.join("berkas.bin")]),
            "klik kolom centang pada baris anak harus memilih anak tersebut"
        );

        // Klik kotak centang pada baris temuan: memilih seluruh temuan.
        app.on_mouse(left_click(areas2.list.x + 2, fy), &areas2);
        assert_eq!(
            run_fake_clean(&app).0,
            path_set([root.join("sub"), root.join("berkas.bin")]),
            "klik centang pada temuan harus memilih seluruh temuan"
        );

        // Klik kolom centang pada baris anak lagi: membatalkan anak dan memecah temuan.
        app.on_mouse(left_click(areas2.list.x + 2, by), &areas2);
        let (buf3, areas3) = render_frame_sized(&app, 100, 30);
        assert!(highlighted_list_row(&buf3, areas3.list).contains("berkas.bin"));
        assert_eq!(
            run_fake_clean(&app).0,
            path_set([root.join("sub")]),
            "klik kolom centang pada baris anak saat temuan terpilih harus membatalkan anak tersebut"
        );

        // Klik nama folder anak (bukan penanda dan bukan kotak centang): memindahkan sorotan tanpa membuka atau mengubah pilihan.
        let sy = find_list_row_y(&buf3, areas3.list, "sub/").expect("sub/ harus tampil");
        let sub_band = ratatui::layout::Rect {
            x: list_in.x,
            y: sy,
            width: list_in.width,
            height: 1,
        };
        let (_, sub_marker_x, _) = find_text_span(&buf3, sub_band, "▸").expect("penanda ▸ sub/ harus ada");
        let (_, sub_name_x, _) = find_text_span(&buf3, sub_band, "sub/").expect("nama sub/ harus ada");

        app.on_mouse(left_click(sub_name_x, sy), &areas3);
        let (buf4, areas4) = render_frame_sized(&app, 100, 30);
        assert!(highlighted_list_row(&buf4, areas4.list).contains("sub/"));
        assert!(
            find_list_row_y(&buf4, areas4.list, "isi.bin").is_none(),
            "klik nama folder anak (bukan ▸) tidak boleh membukanya"
        );
        assert_eq!(
            run_fake_clean(&app).0,
            path_set([root.join("sub")]),
            "klik nama folder tidak boleh mengubah pilihan"
        );

        // Klik penanda ▸ pada folder anak membukanya, lalu klik ▾ menutupnya.
        app.on_mouse(left_click(sub_marker_x, sy), &areas4);
        wait_tree_loaded(&mut app, 100, 30);
        let (buf5, areas5) = render_frame_sized(&app, 100, 30);
        assert!(
            find_list_row_y(&buf5, areas5.list, "isi.bin").is_some(),
            "klik ▸ pada folder anak harus menampilkan isinya"
        );
        let (_, close_x, _) = find_text_span(&buf5, sub_band, "▾").expect("penanda ▾ sub/ harus ada");
        app.on_mouse(left_click(close_x, sy), &areas5);
        let (buf6, areas6) = render_frame_sized(&app, 100, 30);
        assert!(
            find_list_row_y(&buf6, areas6.list, "isi.bin").is_none(),
            "klik ▾ pada folder anak harus menutupnya kembali"
        );
    }

    #[test]
    fn tree_footer_enter_buka_tutup_shows_pilih_on_checkable_child_and_stable_height() {
        for width in [60u16, 80, 100, 130] {
            let home = fake_home(&format!("tree-footer-{width}"));
            let root = home.join("Library/Caches/FooterTest");
            write_bytes(&root.join("sub/isi.bin"), 32 * 1024);
            write_bytes(&root.join("berkas.bin"), 8 * 1024);
            write_bytes(&root.join("kunci.jks"), 4 * 1024);

            let item = scan::scan_rule(
                &home,
                make_rule(
                    "uji-ftr",
                    "Packages",
                    "Cache Footer",
                    "Library/Caches/FooterTest",
                    Level::Aman,
                ),
            )
            .unwrap();
            let mut app = tree_base_app(home, vec![item]);
            let ctx = format!("tree footer width={width}");

            // Temuan tertutup: Enter Open + Space Select.
            let (b0, a0) = render_frame_sized(&app, width, 30);
            let f0 = footer_rect(&b0, &a0);
            let base_h = f0.height;
            assert_footer_pairs(
                &b0,
                f0,
                &[("Enter", "Open"), ("Space", "Select")],
                &format!("{ctx} tertutup"),
            );

            // Temuan terbuka: Enter Close + Space Select.
            app.on_key(press(KeyCode::Enter));
            wait_tree_loaded(&mut app, width, 30);
            let (b1, a1) = render_frame_sized(&app, width, 30);
            let f1 = footer_rect(&b1, &a1);
            assert_eq!(f1.height, base_h, "{ctx}: tinggi footer berubah saat temuan dibuka");
            assert_footer_pairs(
                &b1,
                f1,
                &[("Enter", "Close"), ("Space", "Select")],
                &format!("{ctx} terbuka"),
            );

            // Folder anak tertutup (checkable): Enter Open + Space Select.
            move_to_row(&mut app, "sub/", width, 30);
            let (b2, a2) = render_frame_sized(&app, width, 30);
            let f2 = footer_rect(&b2, &a2);
            assert_eq!(f2.height, base_h, "{ctx}: tinggi footer berubah di folder anak");
            assert_footer_pairs(
                &b2,
                f2,
                &[("Enter", "Open"), ("Space", "Select")],
                &format!("{ctx} folder anak tertutup"),
            );

            // Folder anak terbuka (checkable): Enter Close + Space Select.
            app.on_key(press(KeyCode::Enter));
            wait_tree_loaded(&mut app, width, 30);
            let (b3, a3) = render_frame_sized(&app, width, 30);
            let f3 = footer_rect(&b3, &a3);
            assert_eq!(
                f3.height, base_h,
                "{ctx}: tinggi footer berubah saat folder anak dibuka"
            );
            assert_footer_pairs(
                &b3,
                f3,
                &[("Enter", "Close"), ("Space", "Select")],
                &format!("{ctx} folder anak terbuka"),
            );

            // File anak checkable (tidak expandable): Enter View, tampil Space Select -> Unselect.
            move_to_row(&mut app, "isi.bin", width, 30);
            let (b4, a4) = render_frame_sized(&app, width, 30);
            let f4 = footer_rect(&b4, &a4);
            assert_eq!(f4.height, base_h, "{ctx}: tinggi footer berubah di baris file anak");
            assert_footer_pairs(
                &b4,
                f4,
                &[("Enter", "View"), ("Space", "Select")],
                &format!("{ctx} file anak"),
            );
            let f4_text = rect_text(&b4, f4);
            assert!(
                !f4_text.contains("Open") && !f4_text.contains("Close"),
                "{ctx}: {f4_text}"
            );

            app.on_key(press(KeyCode::Char(' ')));
            let (b4b, a4b) = render_frame_sized(&app, width, 30);
            let f4b = footer_rect(&b4b, &a4b);
            assert_eq!(
                f4b.height, base_h,
                "{ctx}: tinggi footer berubah saat file anak dipilih"
            );
            assert_footer_pairs(
                &b4b,
                f4b,
                &[("Space", "Unselect")],
                &format!("{ctx} file anak terpilih"),
            );

            // File .jks (tidak bisa dipilih): tanpa Space; Enter hanya membuka info, isinya disembunyikan.
            move_to_row(&mut app, "kunci.jks", width, 30);
            let (bj, aj) = render_frame_sized(&app, width, 30);
            let fj = footer_rect(&bj, &aj);
            assert_eq!(fj.height, base_h, "{ctx}: tinggi footer berubah di baris .jks");
            assert_footer_pairs(&bj, fj, &[("Enter", "View")], &format!("{ctx} jks"));
            assert!(!has_chip(&bj, fj, "Space"));

            // Fokus kategori: tanpa Enter dan tanpa Space, tinggi footer tetap sama.
            app.on_key(press(KeyCode::Left));
            let (b5, a5) = render_frame_sized(&app, width, 30);
            let f5 = footer_rect(&b5, &a5);
            assert_eq!(f5.height, base_h, "{ctx}: tinggi footer berubah di fokus kategori");
            assert!(!has_chip(&b5, f5, "Enter"));
            assert!(!has_chip(&b5, f5, "Space"));
        }
    }

    #[test]
    fn confirm_tree_format_multi_root_sizes_skipped_total_and_scroll() {
        let home = fake_home("confirm-tree");
        let brew = home.join("Library/Caches/Homebrew");
        write_bytes(&brew.join("bersih/ok.bin"), 24 * 1024);
        write_bytes(&brew.join("berisi-jks/besar.bin"), 512 * 1024);
        write_bytes(&brew.join("berisi-jks/sub/release.jks"), 1);
        #[cfg(unix)]
        {
            write_bytes(&home.join("luar/x.bin"), 8 * 1024);
            std::os::unix::fs::symlink(home.join("luar/x.bin"), brew.join("tautan")).unwrap();
        }
        let bersih_bytes = scan::disk_usage(&brew.join("bersih"), &mut false);
        let jks_bytes = scan::disk_usage(&brew.join("berisi-jks"), &mut false);
        let bersih_size = scan::human(bersih_bytes);
        let jks_size = scan::human(jks_bytes);
        let combined_size = scan::human(bersih_bytes + jks_bytes);
        assert_ne!(bersih_size, combined_size);

        write_bytes(&home.join("Library/Caches/Google/AndroidStudio2025/a.bin"), 32 * 1024);
        write_bytes(&home.join("Library/Caches/Google/AndroidStudio2026/b.bin"), 16 * 1024);
        let a_size = scan::human(scan::disk_usage(
            &home.join("Library/Caches/Google/AndroidStudio2025/a.bin"),
            &mut false,
        ));
        let b_size = scan::human(scan::disk_usage(
            &home.join("Library/Caches/Google/AndroidStudio2026/b.bin"),
            &mut false,
        ));

        let item_brew = scan::scan_rule(
            &home,
            make_rule(
                "uji-brew",
                "Packages",
                "Cache Homebrew",
                "Library/Caches/Homebrew",
                Level::Aman,
            ),
        )
        .unwrap();
        let item_studio = scan::scan_rule(
            &home,
            make_rule(
                "uji-studio",
                "Android",
                "Cache Studio",
                "Library/Caches/Google/AndroidStudio*",
                Level::Cek,
            ),
        )
        .unwrap();
        assert_eq!(item_studio.roots.len(), 2);

        let mut app = tree_base_app(home.clone(), vec![item_brew, item_studio]);
        app.selected.insert("uji-brew".into());
        app.selected.insert("uji-studio".into());
        let clean_key = app.cfg.keys.clean;
        app.on_key(ctrl(clean_key));
        wait_confirm(&mut app);

        let (buf, _) = render_frame_sized(&app, 120, 35);
        let inner = find_box_inner(&buf, "confirm");
        let lines: Vec<String> = (0..inner.height).map(|r| row_text(&buf, inner, r)).collect();
        let full = lines.join("\n");

        // Total per temuan hanya menjumlahkan target yang tidak dilewati.
        let brew_hdr = lines
            .iter()
            .find(|l| l.contains("Cache Homebrew"))
            .unwrap_or_else(|| panic!("header Cache Homebrew tidak ditemukan:\n{full}"));
        assert!(
            brew_hdr.contains("SAFE") && brew_hdr.contains(&bersih_size) && !brew_hdr.contains(&combined_size),
            "total Cache Homebrew harus hanya ukuran target yang tidak dilewati ({bersih_size}), dapat: {brew_hdr:?}"
        );

        let branch_col = |line: &str| -> usize {
            line.find("├─")
                .or_else(|| line.find("└─"))
                .map(|i| line[..i].chars().count())
                .unwrap_or_else(|| panic!("baris konfirmasi harus memakai cabang ├─ atau └─: {line:?}"))
        };

        let bersih_line = lines
            .iter()
            .find(|l| l.contains("~/Library/Caches/Homebrew/bersih"))
            .unwrap_or_else(|| panic!("target bersih tidak ditemukan:\n{full}"));
        let _ = branch_col(bersih_line);
        assert!(
            bersih_line.contains(&bersih_size),
            "target bersih harus memuat ukuran {bersih_size}: {bersih_line:?}"
        );

        let jks_line = lines
            .iter()
            .find(|l| l.contains("~/Library/Caches/Homebrew/berisi-jks"))
            .unwrap_or_else(|| panic!("target berisi-jks tidak ditemukan:\n{full}"));
        let _ = branch_col(jks_line);
        assert!(
            jks_line.contains(&jks_size) && jks_line.contains("skipped: contains a keystore"),
            "target berisi-jks harus memuat ukuran ({jks_size}) dan 'skipped: contains a keystore': {jks_line:?}"
        );

        #[cfg(unix)]
        {
            let sym_line = lines
                .iter()
                .find(|l| l.contains("~/Library/Caches/Homebrew/tautan"))
                .unwrap_or_else(|| panic!("target tautan tidak ditemukan:\n{full}"));
            let _ = branch_col(sym_line);
            assert!(
                sym_line.contains("skipped: symlink skipped"),
                "symlink di konfirmasi harus ditolak sama seperti clean::check_target: {sym_line:?}"
            );
        }

        // Multi-root: tingkat folder root disisipkan di antara temuan dan target, target lebih menjorok.
        let root_2025 = lines
            .iter()
            .find(|l| l.contains("AndroidStudio2025") && !l.contains("a.bin"))
            .unwrap_or_else(|| panic!("node root AndroidStudio2025 harus tampil di konfirmasi:\n{full}"));
        let root_2026 = lines
            .iter()
            .find(|l| l.contains("AndroidStudio2026") && !l.contains("b.bin"))
            .unwrap_or_else(|| panic!("node root AndroidStudio2026 harus tampil di konfirmasi:\n{full}"));
        let target_a = lines
            .iter()
            .find(|l| l.contains("~/Library/Caches/Google/AndroidStudio2025/a.bin"))
            .unwrap_or_else(|| panic!("target a.bin tidak ditemukan:\n{full}"));
        let target_b = lines
            .iter()
            .find(|l| l.contains("~/Library/Caches/Google/AndroidStudio2026/b.bin"))
            .unwrap_or_else(|| panic!("target b.bin tidak ditemukan:\n{full}"));
        assert!(
            branch_col(target_a) > branch_col(root_2025),
            "target a.bin harus di bawah node root"
        );
        assert!(
            branch_col(target_b) > branch_col(root_2026),
            "target b.bin harus di bawah node root"
        );
        assert!(target_a.contains(&a_size) && target_b.contains(&b_size));

        // Tanpa batas jumlah target & bisa digulir sampai entri terakhir (40 target).
        let home_scroll = fake_home("confirm-scroll-40");
        let dir_scroll = home_scroll.join("Library/Caches/Scroll40");
        for i in 0..40usize {
            write_bytes(&dir_scroll.join(format!("t-{i:02}.bin")), 4096);
        }
        let item_scroll = scan::scan_rule(
            &home_scroll,
            make_rule(
                "uji-s40",
                "Packages",
                "Cache 40",
                "Library/Caches/Scroll40",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app_s = tree_base_app(home_scroll, vec![item_scroll]);
        app_s.selected.insert("uji-s40".into());
        app_s.on_key(ctrl(app_s.cfg.keys.clean));
        wait_confirm(&mut app_s);

        for _ in 0..120 {
            app_s.on_key(press(KeyCode::Down));
        }
        let (buf_s, _) = render_frame_sized(&app_s, 100, 24);
        let s_text = rect_text(&buf_s, find_box_inner(&buf_s, "confirm"));
        assert!(
            s_text.contains("└─") && s_text.contains("~/Library/Caches/Scroll40/t-39.bin"),
            "target ke-40 harus terjangkau dengan └─ tanpa cap:\n{s_text}"
        );
    }

    #[test]
    fn confirm_background_thread_shows_menghitung_ignores_y_and_cancels_on_other_key() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        let home = fake_home("confirm-bg");
        write_bytes(&home.join("Library/Caches/Homebrew/item-a.bin"), 16 * 1024);
        let item = scan::scan_rule(
            &home,
            make_rule("uji-bg", "Packages", "Cache BG", "Library/Caches/Homebrew", Level::Aman),
        )
        .unwrap();
        let id = item.rule.id.clone();
        let mut app = tree_base_app(home.clone(), vec![item]);
        app.selected.insert(id);
        assert!(app.dry_run, "harus dry_run agar tidak pernah memanggil Trash sungguhan");
        let clean_key = app.cfg.keys.clean;

        let ui_thread = thread::current().id();
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_hook = Arc::clone(&finished);
        let guard = on_confirm_compute_for(home.clone(), move || {
            let _ = entered_tx.lock().unwrap().send(thread::current().id());
            let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(2));
            finished_hook.store(true, Ordering::SeqCst);
        });

        app.on_key(ctrl(clean_key));
        assert!(
            !finished.load(Ordering::SeqCst),
            "membuka konfirmasi tidak boleh memblokir thread UI"
        );
        assert!(matches!(app.mode, Mode::Confirm { .. }));

        let (buf_wait, _) = render_frame_sized(&app, 100, 30);
        let wait_text = rect_text(&buf_wait, find_box_inner(&buf_wait, "confirm"));
        assert!(
            wait_text.contains("Calculating..."),
            "saat konfirmasi masih menghitung harus menampilkan 'Calculating...':\n{wait_text}"
        );

        let worker_thread = entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("perhitungan konfirmasi harus berjalan di thread latar belakang");
        assert_ne!(
            worker_thread, ui_thread,
            "perhitungan konfirmasi tidak boleh berjalan di thread UI"
        );

        // Negatif: 'y' diabaikan selama perhitungan belum selesai.
        app.on_key(press(KeyCode::Char('y')));
        assert!(
            matches!(app.mode, Mode::Confirm { .. }),
            "'y' harus diabaikan saat konfirmasi masih menghitung"
        );

        // Tombol gulir tidak membatalkan; tombol lain langsung membatalkan.
        app.on_key(press(KeyCode::Down));
        assert!(matches!(app.mode, Mode::Confirm { .. }));
        app.on_key(press(KeyCode::Char('x')));
        assert!(
            matches!(app.mode, Mode::List),
            "tombol non-gulir lain harus tetap membatalkan konfirmasi saat menghitung"
        );

        let _ = release_tx.send(());
        drop(guard);

        // Setelah selesai menghitung, 'Calculating...' hilang dan 'y' (dry-run) membuka hasil.
        app.on_key(ctrl(clean_key));
        assert!(matches!(app.mode, Mode::Confirm { .. }));
        wait_confirm(&mut app);

        let (buf_done, _) = render_frame_sized(&app, 100, 30);
        let done_text = rect_text(&buf_done, find_box_inner(&buf_done, "confirm"));
        assert!(
            !done_text.contains("Calculating..."),
            "setelah selesai menghitung, 'Calculating...' harus hilang:\n{done_text}"
        );
        assert!(done_text.contains("~/Library/Caches/Homebrew/item-a.bin"));

        assert!(app.dry_run, "harus dry_run sebelum menekan 'y'");
        app.on_key(press(KeyCode::Char('y')));
        assert!(
            matches!(app.mode, Mode::Report(_)),
            "setelah perhitungan selesai, 'y' harus melanjutkan ke Mode::Report"
        );
    }

    fn run_fake_clean(app: &App) -> (BTreeSet<PathBuf>, Vec<String>) {
        let chosen = app.chosen();
        let refs: Vec<&Item> = chosen.iter().collect();
        let mut moved = BTreeSet::new();
        let report = clean::run_with(&app.home, &refs, false, |p| {
            assert!(moved.insert(p.to_path_buf()), "path dipindah dua kali: {}", p.display());
            Ok(())
        });
        (moved, report)
    }

    fn path_set<const N: usize>(paths: [PathBuf; N]) -> BTreeSet<PathBuf> {
        paths.into_iter().collect()
    }

    fn row_by_needle(app: &App, needle: &str) -> String {
        let (buf, areas) = render_frame_sized(app, 120, 40);
        list_rows(&buf, areas.list)
            .into_iter()
            .find(|r| r.contains(needle))
            .unwrap_or_else(|| {
                panic!(
                    "baris '{needle}' tidak ditemukan:\n{}",
                    rect_text(&buf, inner_rect(areas.list))
                )
            })
    }

    fn header_line_text(app: &App) -> String {
        let (buf, _) = render_frame_sized(app, 130, 30);
        row_text(
            &buf,
            ratatui::layout::Rect {
                x: 0,
                y: 0,
                width: buf.area.width,
                height: 1,
            },
            0,
        )
    }

    fn expand_row(app: &mut App, needle: &str) {
        move_to_row(app, needle, 120, 40);
        app.on_key(press(KeyCode::Enter));
        wait_tree_loaded(app, 120, 40);
    }

    fn toggle_row(app: &mut App, needle: &str) {
        move_to_row(app, needle, 120, 40);
        app.on_key(press(KeyCode::Char(' ')));
    }

    #[test]
    fn selection_deep_propagation_all_children_keep_folder_partial_and_partial_folder_consolidates() {
        let home = fake_home("sel-deep");
        let root = home.join("Library/Caches/DeepSel");
        write_bytes(&root.join("dir_a/dir_b/dir_c/f1.bin"), 32 * 1024);
        write_bytes(&root.join("dir_a/dir_b/dir_c/f2.bin"), 16 * 1024);
        write_bytes(&root.join("dir_a/dir_b/sib_c.bin"), 8 * 1024);
        write_bytes(&root.join("dir_a/sib_b.bin"), 8 * 1024);
        write_bytes(&root.join("sib_a.bin"), 8 * 1024);

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-deep",
                "Packages",
                "Cache Deep",
                "Library/Caches/DeepSel",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home, vec![item]);

        expand_row(&mut app, "Cache Deep");
        expand_row(&mut app, "dir_a/");
        expand_row(&mut app, "dir_b/");
        expand_row(&mut app, "dir_c/");

        // Centang satu file 4 tingkat ke dalam: leluhur jadi [-], hanya file tersebut yang dipindah.
        toggle_row(&mut app, "f1.bin");
        assert!(row_by_needle(&app, "f1.bin").starts_with("[x]"));
        assert!(row_by_needle(&app, "f2.bin").starts_with("[ ]"));
        for anc in ["dir_c/", "dir_b/", "dir_a/", "Cache Deep"] {
            assert!(
                row_by_needle(&app, anc).starts_with("[-]"),
                "leluhur '{anc}' harus [-], dapat: {:?}",
                row_by_needle(&app, anc)
            );
        }
        assert_eq!(
            run_fake_clean(&app).0,
            path_set([root.join("dir_a/dir_b/dir_c/f1.bin")])
        );

        // Centang semua anak dir_c/ satu per satu: dir_c/ TETAP [-] dan tidak dipindah sebagai folder utuh.
        toggle_row(&mut app, "f2.bin");
        assert!(row_by_needle(&app, "f1.bin").starts_with("[x]"));
        assert!(row_by_needle(&app, "f2.bin").starts_with("[x]"));
        assert!(
            row_by_needle(&app, "dir_c/").starts_with("[-]"),
            "mencentang semua anak satu per satu tidak boleh mengubah folder jadi [x]"
        );
        assert_eq!(
            run_fake_clean(&app).0,
            path_set([
                root.join("dir_a/dir_b/dir_c/f1.bin"),
                root.join("dir_a/dir_b/dir_c/f2.bin"),
            ])
        );

        // Centang folder parsial dir_c/: berubah jadi [x], turunan dibuang, hanya dir_c yang dipindah.
        toggle_row(&mut app, "dir_c/");
        assert!(row_by_needle(&app, "dir_c/").starts_with("[x]"));
        assert!(row_by_needle(&app, "f1.bin").starts_with("[x]"));
        assert!(row_by_needle(&app, "f2.bin").starts_with("[x]"));
        assert!(row_by_needle(&app, "dir_b/").starts_with("[-]"));
        assert_eq!(run_fake_clean(&app).0, path_set([root.join("dir_a/dir_b/dir_c")]));
    }

    #[test]
    fn uncheck_deep_inside_checked_finding_and_folder_splits_and_ignores_new_files() {
        let home = fake_home("sel-split");
        let root = home.join("Library/Caches/SplitSel");
        write_bytes(&root.join("top_sib.bin"), 32 * 1024);
        write_bytes(&root.join("keep.jks"), 4 * 1024);
        write_bytes(&root.join("dir_a/sib_a.bin"), 16 * 1024);
        write_bytes(&root.join("dir_a/secret.KEYSTORE"), 4 * 1024);
        write_bytes(&root.join("dir_a/dir_b/keep_leaf.bin"), 16 * 1024);
        write_bytes(&root.join("dir_a/dir_b/drop_leaf.bin"), 8 * 1024);
        #[cfg(unix)]
        {
            write_bytes(&home.join("luar_split/x.bin"), 8 * 1024);
            std::os::unix::fs::symlink(home.join("luar_split/x.bin"), root.join("sym_top")).unwrap();
        }

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-split",
                "Packages",
                "Cache Split",
                "Library/Caches/SplitSel",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home, vec![item]);

        // Pilih seluruh temuan, lalu buka sampai kedalaman daun.
        app.on_key(press(KeyCode::Char(' ')));
        assert!(row_by_needle(&app, "Cache Split").starts_with("[x]"));
        expand_row(&mut app, "Cache Split");
        expand_row(&mut app, "dir_a/");
        expand_row(&mut app, "dir_b/");

        for checked in [
            "dir_a/",
            "dir_b/",
            "keep_leaf.bin",
            "drop_leaf.bin",
            "top_sib.bin",
            "sib_a.bin",
        ] {
            assert!(
                row_by_needle(&app, checked).starts_with("[x]"),
                "turunan '{checked}' dari temuan terpilih harus [x]"
            );
        }
        assert!(row_by_needle(&app, "keep.jks").starts_with(" - "));
        assert!(row_by_needle(&app, "secret.KEYSTORE").starts_with(" - "));
        #[cfg(unix)]
        assert!(row_by_needle(&app, "sym_top").starts_with(" - "));

        // Batal pilih satu daun di dalam temuan terpilih -> pecah per tingkat tanpa induk, tanpa daun batal, tanpa .jks/symlink.
        toggle_row(&mut app, "drop_leaf.bin");
        assert!(row_by_needle(&app, "drop_leaf.bin").starts_with("[ ]"));
        assert!(row_by_needle(&app, "keep_leaf.bin").starts_with("[x]"));
        assert!(row_by_needle(&app, "sib_a.bin").starts_with("[x]"));
        assert!(row_by_needle(&app, "top_sib.bin").starts_with("[x]"));
        for partial in ["dir_b/", "dir_a/", "Cache Split"] {
            assert!(row_by_needle(&app, partial).starts_with("[-]"));
        }

        // File baru yang muncul SETELAH pemecahan tidak boleh pernah ikut dipindah.
        write_bytes(&root.join("dir_a/dir_b/late_b.bin"), 4096);
        write_bytes(&root.join("dir_a/late_a.bin"), 4096);
        write_bytes(&root.join("late_root.bin"), 4096);

        let expected_after_finding_split = path_set([
            root.join("top_sib.bin"),
            root.join("dir_a/sib_a.bin"),
            root.join("dir_a/dir_b/keep_leaf.bin"),
        ]);
        let chosen_targets: BTreeSet<PathBuf> = app.chosen().into_iter().flat_map(|i| i.targets).collect();
        assert_eq!(chosen_targets, expected_after_finding_split);
        // dir_a berisi keystore: seluruh entri teratas itu dilewati, saudara di luarnya tetap dipindah.
        let (moved, report) = run_fake_clean(&app);
        assert_eq!(moved, path_set([root.join("top_sib.bin")]));
        assert!(report[0].contains("contains a keystore"), "{report:?}");
        // Tanpa keystore (file dummy), yang dipindah persis path yang dicentang.
        fs::remove_file(root.join("dir_a/secret.KEYSTORE")).unwrap();
        assert_eq!(run_fake_clean(&app).0, expected_after_finding_split);

        // Uji juga pemecahan di dalam folder yang dicentang utuh (bukan temuan utuh).
        toggle_row(&mut app, "top_sib.bin");
        toggle_row(&mut app, "dir_a/");
        assert!(row_by_needle(&app, "dir_a/").starts_with("[x]"));
        toggle_row(&mut app, "keep_leaf.bin");
        write_bytes(&root.join("dir_a/dir_b/late_folder_split.bin"), 4096);

        let expected_after_folder_split =
            path_set([root.join("dir_a/sib_a.bin"), root.join("dir_a/dir_b/drop_leaf.bin")]);
        assert_eq!(run_fake_clean(&app).0, expected_after_folder_split);
    }

    #[test]
    fn safety_jks_inside_checked_folder_and_sibling_custom_git_and_symlink_swap() {
        // 1. .jks di dalam folder terpilih DAN sebagai saudara di entri top-level yang sama.
        let home = fake_home("sel-safety-jks");
        let root = home.join("Library/Caches/SafeJks");
        write_bytes(&root.join("with_jks/sub_jks/clean_inside.bin"), 16 * 1024);
        write_bytes(&root.join("with_jks/other/release.jks"), 4 * 1024);
        write_bytes(&root.join("clean_top/sub_clean/ok_deep.bin"), 16 * 1024);
        write_bytes(&root.join("folder_jks/nested/app.keystore"), 8 * 1024);

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-jks",
                "Packages",
                "Cache JKS",
                "Library/Caches/SafeJks",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home, vec![item]);
        expand_row(&mut app, "Cache JKS");
        toggle_row(&mut app, "folder_jks/");
        expand_row(&mut app, "with_jks/");
        expand_row(&mut app, "other/");
        assert!(row_by_needle(&app, "release.jks").starts_with(" - "));
        toggle_row(&mut app, "release.jks");
        assert!(row_by_needle(&app, "release.jks").starts_with(" - "));
        expand_row(&mut app, "sub_jks/");
        toggle_row(&mut app, "clean_inside.bin");
        expand_row(&mut app, "clean_top/");
        expand_row(&mut app, "sub_clean/");
        toggle_row(&mut app, "ok_deep.bin");

        let (moved_jks, report_jks) = run_fake_clean(&app);
        assert_eq!(moved_jks, path_set([root.join("clean_top/sub_clean/ok_deep.bin")]));
        assert!(
            report_jks[0].to_lowercase().contains("keystore"),
            "laporan harus menyebut keystore: {:?}",
            report_jks
        );

        // 2. .git pada aturan kustom menolak target di dalam entri top-level yang sama.
        let home_git = fake_home("sel-safety-git");
        let root_git = home_git.join("Library/Caches/SafeGit");
        write_bytes(&root_git.join("git_top/.git/config"), 64);
        write_bytes(&root_git.join("git_top/deep_a/cache_git.bin"), 16 * 1024);
        write_bytes(&root_git.join("plain_top/deep_b/ok_plain.bin"), 16 * 1024);
        let item_git = scan::scan_rule(
            &home_git,
            make_rule(
                "custom:git",
                "Custom",
                "Cache Kustom Git",
                "Library/Caches/SafeGit",
                Level::Cek,
            ),
        )
        .unwrap();
        let mut app_git = tree_base_app(home_git, vec![item_git]);
        expand_row(&mut app_git, "Cache Kustom Git");
        expand_row(&mut app_git, "git_top/");
        expand_row(&mut app_git, "deep_a/");
        toggle_row(&mut app_git, "cache_git.bin");
        expand_row(&mut app_git, "plain_top/");
        expand_row(&mut app_git, "deep_b/");
        toggle_row(&mut app_git, "ok_plain.bin");

        let (moved_git, report_git) = run_fake_clean(&app_git);
        assert_eq!(moved_git, path_set([root_git.join("plain_top/deep_b/ok_plain.bin")]));
        assert!(
            report_git[0].to_lowercase().contains("git"),
            "laporan kustom harus menyebut git: {:?}",
            report_git
        );

        // 3. Symlink di tengah path & folder yang ditukar jadi symlink SETELAH dicentang.
        #[cfg(unix)]
        {
            let home_sym = fake_home("sel-safety-sym-swap");
            let outside = home_sym.join("outside_precious");
            write_bytes(&outside.join("precious.txt"), 1024);

            let root_sym = home_sym.join("Library/Caches/SymSwap");
            write_bytes(&root_sym.join("top/swap_dir/leaf.bin"), 16 * 1024);
            write_bytes(&root_sym.join("top/safe.bin"), 8 * 1024);
            std::os::unix::fs::symlink(&outside, root_sym.join("top/mid_link")).unwrap();

            let item_sym = scan::scan_rule(
                &home_sym,
                make_rule(
                    "uji-swap",
                    "Packages",
                    "Cache Swap",
                    "Library/Caches/SymSwap",
                    Level::Aman,
                ),
            )
            .unwrap();
            let mut app_sym = tree_base_app(home_sym.clone(), vec![item_sym]);
            expand_row(&mut app_sym, "Cache Swap");
            expand_row(&mut app_sym, "top/");
            assert!(row_by_needle(&app_sym, "mid_link").starts_with(" - "));
            toggle_row(&mut app_sym, "mid_link");
            assert!(row_by_needle(&app_sym, "mid_link").starts_with(" - "));
            expand_row(&mut app_sym, "swap_dir/");
            toggle_row(&mut app_sym, "leaf.bin");
            toggle_row(&mut app_sym, "safe.bin");

            // Tukar swap_dir menjadi symlink ke outside SETELAH leaf.bin dicentang.
            fs::remove_dir_all(root_sym.join("top/swap_dir")).unwrap();
            std::os::unix::fs::symlink(&outside, root_sym.join("top/swap_dir")).unwrap();
            assert_eq!(run_fake_clean(&app_sym).0, path_set([root_sym.join("top/safe.bin")]));

            // Tukar folder yang dicentang langsung menjadi symlink SETELAH folder itu dicentang.
            let root_sym2 = home_sym.join("Library/Caches/SymSwapDir");
            write_bytes(&root_sym2.join("victim_dir/data.bin"), 16 * 1024);
            let item_sym2 = scan::scan_rule(
                &home_sym,
                make_rule(
                    "uji-swap2",
                    "Packages",
                    "Cache Swap2",
                    "Library/Caches/SymSwapDir",
                    Level::Aman,
                ),
            )
            .unwrap();
            let mut app_sym2 = tree_base_app(home_sym, vec![item_sym2]);
            expand_row(&mut app_sym2, "Cache Swap2");
            toggle_row(&mut app_sym2, "victim_dir/");
            fs::remove_dir_all(root_sym2.join("victim_dir")).unwrap();
            std::os::unix::fs::symlink(&outside, root_sym2.join("victim_dir")).unwrap();

            assert!(
                run_fake_clean(&app_sym2).0.is_empty(),
                "folder yang ditukar jadi symlink setelah dicentang tidak boleh dipindah"
            );
            assert!(outside.join("precious.txt").exists());
        }
    }

    #[test]
    fn jangan_manual_and_status_rows_never_checkable_at_any_depth() {
        let home = fake_home("sel-jangan-manual");
        write_bytes(&home.join("Library/Caches/Jgn/j_dir/j_sub/j_file.bin"), 16 * 1024);
        write_bytes(&home.join("Library/Caches/Man/m_dir/m_file.bin"), 16 * 1024);
        write_bytes(&home.join("Library/Caches/StatusBox/ok.bin"), 16 * 1024);
        fs::create_dir_all(home.join("Library/Caches/StatusBox/blank_dir")).unwrap();

        let item_j = scan::scan_rule(
            &home,
            make_rule("uji-j", "System", "Item Jangan", "Library/Caches/Jgn", Level::Jangan),
        )
        .unwrap();
        let item_m = scan::scan_rule(
            &home,
            make_rule("uji-m", "System", "Item Manual", "Library/Caches/Man", Level::Manual),
        )
        .unwrap();
        let item_a = scan::scan_rule(
            &home,
            make_rule(
                "uji-a",
                "Packages",
                "Item Kosong",
                "Library/Caches/StatusBox",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home, vec![item_j, item_m, item_a]);

        expand_row(&mut app, "Item Jangan");
        expand_row(&mut app, "j_dir/");
        expand_row(&mut app, "j_sub/");
        expand_row(&mut app, "Item Manual");
        expand_row(&mut app, "m_dir/");
        expand_row(&mut app, "Item Kosong");
        expand_row(&mut app, "blank_dir/");

        for uncheckable in [
            "Item Jangan",
            "j_dir/",
            "j_sub/",
            "j_file.bin",
            "Item Manual",
            "m_dir/",
            "m_file.bin",
        ] {
            assert!(
                row_by_needle(&app, uncheckable).starts_with(" - "),
                "'{uncheckable}' harus diawali ' - '"
            );
            toggle_row(&mut app, uncheckable);
            let (buf, areas) = render_frame_sized(&app, 120, 40);
            let y = find_list_row_y(&buf, areas.list, uncheckable).unwrap();
            assert!(!has_chip(&buf, footer_rect(&buf, &areas), "Space"));
            app.on_mouse(left_click(areas.list.x + 2, y), &areas);
        }

        let status_row = row_by_needle(&app, "empty");
        assert!(!status_row.contains("[ ]") && !status_row.contains("[x]") && !status_row.contains("[-]"));
        toggle_row(&mut app, "empty");
        let (buf_s, areas_s) = render_frame_sized(&app, 120, 40);
        let ys = find_list_row_y(&buf_s, areas_s.list, "empty").unwrap();
        assert!(!has_chip(&buf_s, footer_rect(&buf_s, &areas_s), "Space"));
        app.on_mouse(left_click(areas_s.list.x + 2, ys), &areas_s);

        assert!(app.chosen().is_empty());
        assert!(run_fake_clean(&app).0.is_empty());
        assert!(header_line_text(&app).contains("selected 0 B "));
    }

    #[test]
    fn multi_root_checkbox_toggles_root_targets_without_moving_root_itself() {
        let home = fake_home("sel-multi-root");
        let ra = home.join("Library/Caches/MultiSelA");
        let rb = home.join("Library/Caches/MultiSelB");
        write_bytes(&ra.join("a1.bin"), 32 * 1024);
        write_bytes(&ra.join("a2.bin"), 16 * 1024);
        write_bytes(&rb.join("b1.bin"), 16 * 1024);

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-mr",
                "Android",
                "Cache MultiSel",
                "Library/Caches/MultiSel*",
                Level::Cek,
            ),
        )
        .unwrap();
        assert_eq!(item.roots.len(), 2);
        let mut app = tree_base_app(home, vec![item]);

        expand_row(&mut app, "Cache MultiSel");
        assert!(row_by_needle(&app, "MultiSelA/").starts_with("[ ]"));
        assert!(row_by_needle(&app, "MultiSelB/").starts_with("[ ]"));

        // Centang root MultiSelA/: semua target di bawah MultiSelA dipilih, root sendiri tidak pernah dipindah.
        toggle_row(&mut app, "MultiSelA/");
        assert!(row_by_needle(&app, "MultiSelA/").starts_with("[x]"));
        assert!(row_by_needle(&app, "MultiSelB/").starts_with("[ ]"));
        assert!(row_by_needle(&app, "Cache MultiSel").starts_with("[-]"));
        assert_eq!(run_fake_clean(&app).0, path_set([ra.join("a1.bin"), ra.join("a2.bin")]));

        // Buka MultiSelA/ dan batal pilih a2.bin -> MultiSelA/ jadi [-], hanya a1.bin yang dipindah.
        expand_row(&mut app, "MultiSelA/");
        toggle_row(&mut app, "a2.bin");
        assert!(row_by_needle(&app, "MultiSelA/").starts_with("[-]"));
        assert!(row_by_needle(&app, "a1.bin").starts_with("[x]"));
        assert!(row_by_needle(&app, "a2.bin").starts_with("[ ]"));
        assert_eq!(run_fake_clean(&app).0, path_set([ra.join("a1.bin")]));

        // Centang MultiSelB/ juga: kedua folder root tetap tidak pernah masuk daftar pindah.
        toggle_row(&mut app, "MultiSelB/");
        let moved = run_fake_clean(&app).0;
        assert_eq!(moved, path_set([ra.join("a1.bin"), rb.join("b1.bin")]));
        assert!(!moved.contains(&ra) && !moved.contains(&rb));
    }

    #[test]
    fn header_dipilih_no_double_counting_and_rescan_drops_selection() {
        let home = fake_home("sel-size-rescan");
        let root = home.join("Library/Caches/SizeTest");
        write_bytes(&root.join("sub/big.bin"), 64 * 1024);
        write_bytes(&root.join("sub/small.bin"), 32 * 1024);
        write_bytes(&root.join("other.bin"), 128 * 1024);

        let sz_big = scan::disk_usage(&root.join("sub/big.bin"), &mut false);
        let sz_small = scan::disk_usage(&root.join("sub/small.bin"), &mut false);
        let sz_sub = scan::disk_usage(&root.join("sub"), &mut false);
        let sz_other = scan::disk_usage(&root.join("other.bin"), &mut false);
        let sz_all = sz_sub + sz_other;

        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        cfg.rules.custom = vec![crate::config::Custom {
            name: "Cache Ukuran".into(),
            path: "Library/Caches/SizeTest".into(),
            note: String::new(),
        }];
        let rescan_key = cfg.keys.rescan;
        let mut app = closed_app(cfg, home);
        assert!(app.dry_run, "dry_run harus tetap default true");
        while app.scanning.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }

        expand_row(&mut app, "Cache Ukuran");
        expand_row(&mut app, "sub/");

        toggle_row(&mut app, "big.bin");
        assert!(
            header_line_text(&app).contains(&format!("selected {} ", scan::human(sz_big))),
            "header: {}",
            header_line_text(&app)
        );

        toggle_row(&mut app, "small.bin");
        assert!(
            header_line_text(&app).contains(&format!("selected {} ", scan::human(sz_big + sz_small))),
            "header: {}",
            header_line_text(&app)
        );

        // Centang sub/ utuh: tidak boleh menghitung ganda sub + big + small.
        toggle_row(&mut app, "sub/");
        assert!(
            header_line_text(&app).contains(&format!("selected {} ", scan::human(sz_sub))),
            "header tidak boleh menghitung ganda setelah sub/ dicentang: {}",
            header_line_text(&app)
        );

        // Centang temuan utuh: total sama dengan ukuran temuan tanpa hitung ganda.
        toggle_row(&mut app, "Cache Ukuran");
        assert!(
            header_line_text(&app).contains(&format!("selected {} ", scan::human(sz_all))),
            "header tidak boleh menghitung ganda setelah temuan dicentang: {}",
            header_line_text(&app)
        );

        // Pecah lagi dengan batal pilih small.bin -> other.bin + big.bin.
        toggle_row(&mut app, "small.bin");
        assert!(
            header_line_text(&app).contains(&format!("selected {} ", scan::human(sz_other + sz_big))),
            "header setelah pecah: {}",
            header_line_text(&app)
        );

        // Rescan membuang seluruh pilihan.
        app.on_key(ctrl(rescan_key));
        while app.scanning.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(app.chosen().is_empty(), "rescan harus membuang semua pilihan");
        assert!(header_line_text(&app).contains("selected 0 B "));
        assert!(row_by_needle(&app, "Cache Ukuran").starts_with("[ ]"));
    }

    #[test]
    fn confirm_list_matches_moved_set_folders_end_with_slash_and_partial_clean_works() {
        let home = fake_home("sel-confirm-eq");
        let root = home.join("Library/Caches/ConfirmSel");
        write_bytes(&root.join("clean_dir/x.bin"), 32 * 1024);
        write_bytes(&root.join("jks_dir/secret.jks"), 16 * 1024);
        write_bytes(&root.join("sub/keep.bin"), 24 * 1024);
        write_bytes(&root.join("sub/unchecked.bin"), 12 * 1024);

        let sz_clean_dir = scan::human(scan::disk_usage(&root.join("clean_dir"), &mut false));
        let sz_jks_dir = scan::human(scan::disk_usage(&root.join("jks_dir"), &mut false));
        let sz_keep = scan::human(scan::disk_usage(&root.join("sub/keep.bin"), &mut false));

        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-csel",
                "Packages",
                "Cache Konfirm",
                "Library/Caches/ConfirmSel",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home.clone(), vec![item]);
        let clean_key = app.cfg.keys.clean;

        expand_row(&mut app, "Cache Konfirm");
        expand_row(&mut app, "sub/");
        toggle_row(&mut app, "clean_dir/");
        toggle_row(&mut app, "jks_dir/");
        toggle_row(&mut app, "keep.bin");
        assert!(row_by_needle(&app, "Cache Konfirm").starts_with("[-]"));

        // Tombol bersihkan bekerja untuk pilihan parsial.
        app.on_key(ctrl(clean_key));
        assert!(
            matches!(app.mode, Mode::Confirm { .. }),
            "Ctrl+clean harus membuka konfirmasi untuk pilihan parsial"
        );
        wait_confirm(&mut app);

        let (buf, _) = render_frame_sized(&app, 140, 35);
        let inner = find_box_inner(&buf, "confirm");
        let lines: Vec<String> = (0..inner.height).map(|r| row_text(&buf, inner, r)).collect();
        let full = lines.join("\n");

        assert!(
            lines
                .iter()
                .any(|l| l.contains("~/Library/Caches/ConfirmSel/clean_dir/  ")
                    && l.contains(&sz_clean_dir)
                    && !l.contains("skipped")),
            "folder harus berakhiran '/' beserta ukuran di konfirmasi:\n{full}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("~/Library/Caches/ConfirmSel/sub/keep.bin  ")
                    && l.contains(&sz_keep)
                    && !l.contains("skipped")),
            "file terpilih harus tampil tanpa '/' beserta ukuran di konfirmasi:\n{full}"
        );
        assert!(
            lines.iter().any(|l| {
                l.contains("~/Library/Caches/ConfirmSel/jks_dir/  ")
                    && l.contains(&sz_jks_dir)
                    && l.contains("skipped: contains a keystore")
            }),
            "folder ber-keystore harus berakhiran '/' dan 'skipped: contains a keystore':\n{full}"
        );
        assert!(
            !full.contains("unchecked.bin") && !full.contains("~/Library/Caches/ConfirmSel/sub/  "),
            "file tidak dipilih dan folder induk parsial tidak boleh tampil di konfirmasi:\n{full}"
        );

        let mut confirm_paths = BTreeSet::new();
        for line in &lines {
            if line.contains("skipped:") {
                continue;
            }
            if let Some(pos) = line.find("~/") {
                let tok = line[pos..].split_whitespace().next().unwrap();
                let rel = tok.trim_start_matches("~/").trim_end_matches('/');
                confirm_paths.insert(home.join(rel));
            }
        }
        let (moved, _) = run_fake_clean(&app);
        assert_eq!(
            confirm_paths, moved,
            "daftar konfirmasi harus sama persis dengan set pindah"
        );
        assert_eq!(moved, path_set([root.join("clean_dir"), root.join("sub/keep.bin")]));

        // Dry-run 'y' (aman, tidak pernah menyentuh Trash sungguhan).
        assert!(app.dry_run, "harus dry_run sebelum menekan 'y'");
        app.on_key(press(KeyCode::Char('y')));
        let Mode::Report(ref report) = app.mode else {
            panic!("dry-run 'y' harus membuka Mode::Report");
        };
        assert!(
            report.lines[0].contains("2 items would move")
                && report.lines[0].contains("1 skipped")
                && report.lines[0].to_lowercase().contains("keystore"),
            "laporan dry-run harus cocok dengan set terpilih: {report:?}"
        );
        assert!(root.join("clean_dir").exists() && root.join("sub/keep.bin").exists());
    }

    #[test]
    fn ctrl_a_with_partial_selections_and_mouse_clicks_at_deep_rows() {
        // 1. Ctrl+A dengan pilihan parsial: melengkapi SAFE ke utuh, lalu membatalkan semua SAFE, tanpa menyentuh non-SAFE.
        let home = fake_home("sel-ctrla-partial");
        let r_a1 = home.join("Library/Caches/CA_A1");
        let r_a2 = home.join("Library/Caches/CA_A2");
        let r_c1 = home.join("Library/Caches/CA_C1");
        let r_j1 = home.join("Library/Caches/CA_J1");
        let r_other = home.join("Library/Caches/CA_Other");
        write_bytes(&r_a1.join("a1_one.bin"), 32 * 1024);
        write_bytes(&r_a1.join("a1_two.bin"), 16 * 1024);
        write_bytes(&r_a2.join("a2_one.bin"), 24 * 1024);
        write_bytes(&r_c1.join("c1_one.bin"), 20 * 1024);
        write_bytes(&r_c1.join("c1_two.bin"), 12 * 1024);
        write_bytes(&r_j1.join("j1_one.bin"), 8 * 1024);
        write_bytes(&r_other.join("o_one.bin"), 16 * 1024);

        let items = vec![
            scan::scan_rule(
                &home,
                make_rule("ca-a1", "Packages", "Aman Satu", "Library/Caches/CA_A1", Level::Aman),
            )
            .unwrap(),
            scan::scan_rule(
                &home,
                make_rule("ca-a2", "Packages", "Aman Dua", "Library/Caches/CA_A2", Level::Aman),
            )
            .unwrap(),
            scan::scan_rule(
                &home,
                make_rule("ca-c1", "Packages", "Cek Satu", "Library/Caches/CA_C1", Level::Cek),
            )
            .unwrap(),
            scan::scan_rule(
                &home,
                make_rule(
                    "ca-j1",
                    "Packages",
                    "Jangan Satu",
                    "Library/Caches/CA_J1",
                    Level::Jangan,
                ),
            )
            .unwrap(),
            scan::scan_rule(
                &home,
                make_rule(
                    "ca-o",
                    "Android",
                    "Android Lain",
                    "Library/Caches/CA_Other",
                    Level::Aman,
                ),
            )
            .unwrap(),
        ];
        let mut app = tree_base_app(home, items);
        expand_row(&mut app, "Android Lain");
        toggle_row(&mut app, "o_one.bin"); // SAFE parsial di kategori lain
        let paket_idx = app.categories().iter().position(|c| c == "Packages").unwrap();
        app.set_category(paket_idx);

        expand_row(&mut app, "Aman Satu");
        toggle_row(&mut app, "a1_one.bin"); // parsial
        toggle_row(&mut app, "Aman Dua"); // utuh
        expand_row(&mut app, "Cek Satu");
        toggle_row(&mut app, "c1_one.bin"); // non-SAFE parsial

        let (b0, a0) = render_frame_sized(&app, 130, 35);
        assert_footer_pairs(
            &b0,
            footer_rect(&b0, &a0),
            &[("Ctrl+A", "Select all safe")],
            "SAFE parsial harus menawarkan Select all safe",
        );

        // Ctrl+A pertama: semua SAFE terlihat menjadi utuh; Cek Satu, Jangan, dan kategori lain tidak tersentuh.
        app.on_key(ctrl('a'));
        assert!(row_by_needle(&app, "Aman Satu").starts_with("[x]"));
        assert!(row_by_needle(&app, "Aman Dua").starts_with("[x]"));
        assert!(row_by_needle(&app, "Cek Satu").starts_with("[-]"));
        assert!(row_by_needle(&app, "Jangan Satu").starts_with(" - "));
        assert_eq!(
            run_fake_clean(&app).0,
            path_set([
                r_a1.join("a1_one.bin"),
                r_a1.join("a1_two.bin"),
                r_a2.join("a2_one.bin"),
                r_c1.join("c1_one.bin"),
                r_other.join("o_one.bin"),
            ])
        );
        let (b1, a1) = render_frame_sized(&app, 130, 35);
        assert_footer_pairs(
            &b1,
            footer_rect(&b1, &a1),
            &[("Ctrl+A", "Unselect safe")],
            "semua SAFE utuh harus menawarkan Unselect safe",
        );

        // Ctrl+A kedua: semua SAFE terlihat dibatalkan; Cek Satu & kategori lain tetap utuh.
        app.on_key(ctrl('a'));
        assert!(row_by_needle(&app, "Aman Satu").starts_with("[ ]"));
        assert!(row_by_needle(&app, "Aman Dua").starts_with("[ ]"));
        assert!(row_by_needle(&app, "Cek Satu").starts_with("[-]"));
        assert_eq!(
            run_fake_clean(&app).0,
            path_set([r_c1.join("c1_one.bin"), r_other.join("o_one.bin")])
        );

        // 2. Klik mouse pada kotak centang di baris dalam, folder parsial, .jks, dan nama file.
        let home_m = fake_home("sel-mouse-deep");
        let root_m = home_m.join("Library/Caches/MouseDeep");
        write_bytes(&root_m.join("sub_m/leaf_m.bin"), 16 * 1024);
        write_bytes(&root_m.join("sub_m/sib_m.bin"), 8 * 1024);
        write_bytes(&root_m.join("sub_m/key_m.jks"), 4 * 1024);

        let item_m = scan::scan_rule(
            &home_m,
            make_rule(
                "uji-md",
                "Packages",
                "Cache MouseDeep",
                "Library/Caches/MouseDeep",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app_m = tree_base_app(home_m, vec![item_m]);
        expand_row(&mut app_m, "Cache MouseDeep");
        expand_row(&mut app_m, "sub_m/");

        let click_checkbox = |app: &mut App, needle: &str| {
            let (buf, areas) = render_frame_sized(app, 120, 40);
            let y = find_list_row_y(&buf, areas.list, needle).unwrap();
            app.on_mouse(left_click(areas.list.x + 2, y), &areas);
        };

        click_checkbox(&mut app_m, "leaf_m.bin");
        assert!(row_by_needle(&app_m, "leaf_m.bin").starts_with("[x]"));
        assert!(row_by_needle(&app_m, "sub_m/").starts_with("[-]"));
        // sub_m berisi keystore: tidak ada yang dipindah darinya.
        assert!(run_fake_clean(&app_m).0.is_empty());
        fs::remove_file(root_m.join("sub_m/key_m.jks")).unwrap();
        assert_eq!(run_fake_clean(&app_m).0, path_set([root_m.join("sub_m/leaf_m.bin")]));

        click_checkbox(&mut app_m, "sub_m/");
        assert!(row_by_needle(&app_m, "sub_m/").starts_with("[x]"));
        assert_eq!(run_fake_clean(&app_m).0, path_set([root_m.join("sub_m")]));

        click_checkbox(&mut app_m, "leaf_m.bin");
        assert!(row_by_needle(&app_m, "leaf_m.bin").starts_with("[ ]"));
        assert!(row_by_needle(&app_m, "sub_m/").starts_with("[-]"));
        assert_eq!(run_fake_clean(&app_m).0, path_set([root_m.join("sub_m/sib_m.bin")]));

        click_checkbox(&mut app_m, "key_m.jks");
        assert!(row_by_needle(&app_m, "key_m.jks").starts_with(" - "));
        assert_eq!(run_fake_clean(&app_m).0, path_set([root_m.join("sub_m/sib_m.bin")]));

        // Klik pada nama file (bukan kolom centang): hanya memindahkan sorotan.
        let (buf_n, areas_n) = render_frame_sized(&app_m, 120, 40);
        let (ly, lx, _) = find_text_span(&buf_n, inner_rect(areas_n.list), "leaf_m.bin").unwrap();
        app_m.on_mouse(left_click(lx, ly), &areas_n);
        assert_eq!(run_fake_clean(&app_m).0, path_set([root_m.join("sub_m/sib_m.bin")]));
    }

    fn preview_app(name: &str) -> (App, PathBuf) {
        let home = fake_home(name);
        let root = home.join("Library/Caches/Lihat");
        write_bytes(&root.join("data.bin"), 8 * 1024);
        let mut binary = vec![b'x'; 8 * 1024];
        binary[0] = 0;
        fs::write(root.join("data.bin"), binary).unwrap();
        fs::write(root.join("catatan.txt"), "ISI-RAHASIA-LAYAR\n".repeat(200)).unwrap();
        fs::write(root.join("rilis.jks"), "ISI-KEYSTORE").unwrap();
        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-lihat",
                "Packages",
                "Cache Lihat",
                "Library/Caches/Lihat",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home.clone(), vec![item]);
        reopen_pane(&mut app);
        expand_row(&mut app, "Cache Lihat");
        (app, home)
    }

    fn screen(app: &App) -> String {
        let (buf, _) = render_frame_sized(app, 120, 40);
        rect_text(&buf, buf.area)
    }

    fn wait_preview(app: &mut App) {
        for _ in 0..400 {
            app.tick();
            if !app.preview_loading() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("pratinjau tidak selesai dimuat");
    }

    fn open_preview(app: &mut App, needle: &str) {
        move_to_row(app, needle, 120, 40);
        app.on_key(press(KeyCode::Enter));
        wait_preview(app);
    }

    #[test]
    fn preview_opens_from_file_row_scrolls_and_closes_with_esc() {
        let (mut app, _) = preview_app("preview-open");
        move_to_row(&mut app, "catatan.txt", 120, 40);
        assert!(screen(&app).contains("Enter  View"));
        let selected_before = app.chosen().len();
        open_preview(&mut app, "catatan.txt");
        let shown = screen(&app);
        assert!(shown.contains("ISI-RAHASIA-LAYAR"), "{shown}");
        assert!(shown.contains("~/Library/Caches/Lihat/catatan.txt"), "{shown}");
        assert!(shown.contains("Esc  Close"));
        app.on_key(press(KeyCode::Tab));
        for key in [
            KeyCode::Down,
            KeyCode::PageDown,
            KeyCode::Char(' '),
            KeyCode::Char('y'),
            KeyCode::Enter,
        ] {
            app.on_key(press(key));
        }
        assert!(screen(&app).contains("ISI-RAHASIA-LAYAR"));
        assert_eq!(app.chosen().len(), selected_before);
        app.on_key(press(KeyCode::Esc));
        assert!(!screen(&app).contains("ISI-RAHASIA-LAYAR"));
        assert!(matches!(app.mode, Mode::List));
    }

    #[test]
    fn preview_shows_info_only_for_binary_and_keystore() {
        let (mut app, _) = preview_app("preview-info");
        open_preview(&mut app, "data.bin");
        let shown = screen(&app);
        assert!(shown.contains("Binary file") && !shown.contains("xxxx"), "{shown}");
        assert!(shown.contains("8.0 KB") && shown.contains("Modified"), "{shown}");
        app.on_key(press(KeyCode::Esc));
        open_preview(&mut app, "rilis.jks");
        let shown = screen(&app);
        assert!(shown.contains("hidden") && !shown.contains("ISI-KEYSTORE"), "{shown}");
    }

    #[cfg(unix)]
    #[test]
    fn preview_content_is_never_sent_to_chat() {
        let (mut app, home) = preview_app("preview-chat");
        let out = home.join("prompt.txt");
        let script = home.join("claude-tiruan");
        // Hanya panggilan tanya (-p) yang mencatat prompt; `auth status` tidak boleh menimpanya.
        let body = format!("#!/bin/sh\n[ \"$1\" = -p ] && cat > '{}'\necho ok\n", out.display());
        ai::write_test_script(&script, &body);
        app.cfg.ai.enabled = true;
        app.cfg.ai.share_listing = true;
        app.cfg.ai.command = script.to_string_lossy().into_owned();
        open_preview(&mut app, "catatan.txt");
        app.on_key(press(KeyCode::Esc));
        app.on_key(press(KeyCode::Char('?')));
        for c in "apa isinya".chars() {
            app.on_key(press(KeyCode::Char(c)));
        }
        app.on_key(press(KeyCode::Enter));
        for _ in 0..800 {
            app.tick();
            if app.pending.is_none() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let prompt = fs::read_to_string(&out).unwrap();
        assert!(
            prompt.contains("apa isinya") && prompt.contains("catatan.txt"),
            "{prompt}"
        );
        assert!(
            !prompt.contains("ISI-RAHASIA-LAYAR") && !prompt.contains("ISI-KEYSTORE"),
            "{prompt}"
        );
    }

    #[test]
    fn only_unmodified_y_confirms() {
        for m in [
            KeyModifiers::CONTROL,
            KeyModifiers::SUPER,
            KeyModifiers::ALT,
            KeyModifiers::META,
        ] {
            let (mut app, _) = preview_app("modified-y");
            app.selected.insert("uji-lihat".into());
            app.on_key(ctrl('c'));
            wait_confirm(&mut app);
            app.on_key(KeyEvent::new(KeyCode::Char('y'), m));
            assert!(
                !matches!(app.mode, Mode::Report(_)),
                "{m:?}+y tidak boleh mengonfirmasi"
            );
        }
    }

    #[test]
    fn failed_confirmation_computation_cancels_and_blocks_y() {
        let (mut app, home) = preview_app("confirm-panic");
        app.selected.insert("uji-lihat".into());
        let _hook = on_confirm_compute_for(home.clone(), || panic!("sengaja gagal"));
        app.on_key(ctrl('c'));
        for _ in 0..200 {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!matches!(app.mode, Mode::Confirm { .. }));
        let shown = screen(&app);
        assert!(shown.contains("cancelled"), "{shown}");
        app.on_key(press(KeyCode::Char('y')));
        assert!(!screen(&app).contains("would move"));
    }

    #[test]
    fn tree_under_a_checked_multi_root_finding_hides_entries_that_will_not_move() {
        let home = fake_home("late-multi");
        write_bytes(&home.join("Library/Caches/G/Studio1/a"), 4096);
        write_bytes(&home.join("Library/Caches/G/Studio2/b"), 4096);
        let item = scan::scan_rule(
            &home,
            make_rule("st", "Android", "Studio", "Library/Caches/G/Studio*", Level::Cek),
        )
        .unwrap();
        let mut app = tree_base_app(home.clone(), vec![item]);
        write_bytes(&home.join("Library/Caches/G/Studio1/late"), 4096);
        app.selected.insert("st".into());
        expand_row(&mut app, "Studio ");
        expand_row(&mut app, "Studio1/");
        assert!(!screen(&app).contains("late"), "{}", screen(&app));
    }

    fn outcome_for(name: &str, keystore: bool, dry: bool, fail: &[&str]) -> (App, clean::Outcome) {
        let home = fake_home(name);
        let root = home.join("Library/Caches/Hasil");
        write_bytes(&root.join("a.bin"), 4096);
        write_bytes(&root.join("b.bin"), 4096);
        if keystore {
            write_bytes(&root.join("k/rilis.jks"), 10);
        }
        let item = scan::scan_rule(
            &home,
            make_rule("h", "Packages", "Hasil", "Library/Caches/Hasil", Level::Aman),
        )
        .unwrap();
        let plan = clean::plan(&home, std::slice::from_ref(&item), std::slice::from_ref(&item));
        let outcome = clean::execute_outcome(&home, &plan, dry, |p| {
            assert!(!dry, "dry-run tidak boleh memindah");
            if fail.iter().any(|f| p.ends_with(f)) {
                Err("gagal disengaja".into())
            } else {
                Ok(())
            }
        });
        (tree_base_app(home, vec![item]), outcome)
    }

    fn shown_report(name: &str, keystore: bool, dry: bool, fail: &[&str]) -> (ReportView, String) {
        let (mut app, outcome) = outcome_for(name, keystore, dry, fail);
        app.mode = Mode::Report(ReportView::from_outcome(&outcome));
        let text = screen(&app);
        (ReportView::from_outcome(&outcome), text)
    }

    #[test]
    fn result_dialog_titles_tell_the_truth() {
        let (view, text) = shown_report("res-ok", false, false, &[]);
        assert_eq!(view.title, "Moved to Trash");
        assert!(
            text.contains("Moved to Trash") && text.contains("2 items, 8.0 KB"),
            "{text}"
        );
        assert!(text.contains("after Trash is emptied"), "{text}");

        let (view, text) = shown_report("res-skip", true, false, &[]);
        assert_eq!(view.title, "Partly moved to Trash");
        assert!(text.contains("2 items, 8.0 KB") && text.contains("keystore"), "{text}");
        assert!(
            text.contains("~/Library/Caches/Hasil/k") && !text.contains("Moved to Trash"),
            "{text}"
        );

        let (view, text) = shown_report("res-part", false, false, &["b.bin"]);
        assert_eq!(view.title, "Partly moved to Trash");
        assert!(
            text.contains("1 item, 4.0 KB") && text.contains("gagal disengaja") && text.contains("b.bin"),
            "{text}"
        );

        let (view, text) = shown_report("res-none", false, false, &["a.bin", "b.bin"]);
        assert_eq!(view.title, "Nothing was moved");
        assert!(text.contains("gagal disengaja"), "{text}");
        assert!(!text.contains("Moved to Trash") && !text.contains("emptied"), "{text}");

        let (view, text) = shown_report("res-dry", true, true, &[]);
        assert_eq!(view.title, "Simulation (dry-run)");
        assert!(
            text.contains("Nothing was moved") && text.contains("2 items would move to Trash (8.0 KB)"),
            "{text}"
        );
        assert!(text.contains("keystore") && !text.contains("Moved to Trash"), "{text}");
    }

    /// Batas dialog yang judulnya `title`.
    fn dialog_rect_on_screen(app: &App, title: &str, width: u16, height: u16) -> ratatui::layout::Rect {
        let (buf, _) = render_frame_sized(app, width, height);
        for y in 0..height {
            let row: Vec<&str> = (0..width).map(|x| buf[(x, y)].symbol()).collect();
            let Some(at) = (0..row.len()).find(|&i| row[i..].concat().starts_with(title)) else {
                continue;
            };
            let Some(left) = (0..at).rev().find(|&i| row[i] == "╭") else {
                continue;
            };
            let Some(right) = (at..row.len()).find(|&i| row[i] == "╮") else {
                continue;
            };
            let left_x = u16::try_from(left).unwrap();
            let bottom = (y + 1..height).find(|&b| buf[(left_x, b)].symbol() == "╰").unwrap();
            return ratatui::layout::Rect::new(left_x, y, u16::try_from(right - left + 1).unwrap(), bottom - y + 1);
        }
        panic!("dialog {title} tidak ditemukan");
    }

    #[test]
    fn small_dialogs_fit_their_content_and_are_centered() {
        let (mut app, outcome) = outcome_for("size-small", false, false, &[]);
        app.mode = Mode::Report(ReportView::from_outcome(&outcome));
        let r = dialog_rect_on_screen(&app, "Moved to Trash", 120, 40);
        assert!(r.width <= 70 && r.height <= 10, "{r:?}");
        assert!(
            r.x.abs_diff(120 - r.right()) <= 1 && r.y.abs_diff(40 - r.bottom()) <= 1,
            "{r:?}"
        );

        app.mode = Mode::List;
        app.selected.insert("h".into());
        app.on_key(ctrl('c'));
        wait_confirm(&mut app);
        let r = dialog_rect_on_screen(&app, " confirm ", 120, 40);
        assert!(r.width <= 70 && r.height <= 14, "{r:?}");
        let text = screen(&app);
        assert!(
            text.contains("a.bin") && text.contains("b.bin") && text.contains("cancel"),
            "{text}"
        );
    }

    #[test]
    fn long_result_dialog_is_capped_and_scrolls() {
        let (mut app, _) = preview_app("size-long");
        let lines: Vec<String> = (0..100).map(|i| format!("baris-{i:03}")).collect();
        app.mode = Mode::Report(ReportView::new("Partly moved to Trash", lines));
        let r = dialog_rect_on_screen(&app, "Partly", 120, 40);
        assert!(r.height <= 32 && r.width <= 96, "{r:?}");
        let text = screen(&app);
        assert!(
            text.contains("baris-000") && !text.contains("baris-099") && text.contains("close"),
            "{text}"
        );
        app.on_key(press(KeyCode::Down));
        assert!(!screen(&app).contains("baris-000"));
        for _ in 0..20 {
            app.on_key(press(KeyCode::PageDown));
            screen(&app);
        }
        let text = screen(&app);
        assert!(
            text.contains("baris-099") && text.contains("close") && text.contains("Partly"),
            "{text}"
        );
        app.on_key(press(KeyCode::PageUp));
        app.on_key(press(KeyCode::Up));
        assert!(matches!(app.mode, Mode::Report(_)));
        let (_, areas) = render_frame_sized(&app, 120, 40);
        for kind in [MouseEventKind::ScrollUp, MouseEventKind::ScrollDown] {
            app.on_mouse(mouse(kind, 60, 20), &areas);
            assert!(matches!(app.mode, Mode::Report(_)));
        }
        app.on_key(press(KeyCode::Char('x')));
        assert!(matches!(app.mode, Mode::List));
    }

    #[test]
    fn dialogs_use_the_width_of_a_narrow_terminal() {
        let (mut app, _) = preview_app("size-narrow");
        let long = format!("~/{}", "folder-panjang/".repeat(12));
        app.mode = Mode::Report(ReportView::new("Nothing was moved", vec![long]));
        let r = dialog_rect_on_screen(&app, "Nothing", 50, 18);
        assert!(r.width >= 48 && r.right() <= 50 && r.bottom() <= 18, "{r:?}");
        let (buf, _) = render_frame_sized(&app, 50, 18);
        assert!(rect_text(&buf, buf.area).contains("any key"));
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn pane_app(name: &str) -> (App, PathBuf) {
        let home = fake_home(name);
        let root = home.join("Library/Caches/Lihat");
        write_bytes(&root.join("data.bin"), 8 * 1024);
        fs::write(root.join("data.bin"), [0u8; 8 * 1024]).unwrap();
        fs::write(root.join("catatan.txt"), "ISI-RAHASIA-LAYAR\n".repeat(200)).unwrap();
        fs::write(root.join("rilis.jks"), "ISI-KEYSTORE").unwrap();
        let numbered: String = (0..200).map(|i| format!("nomor-{i:03}\n")).collect();
        fs::write(root.join("urut.txt"), numbered).unwrap();
        std::os::unix::fs::symlink(root.join("catatan.txt"), root.join("tautan")).unwrap();
        let item = scan::scan_rule(
            &home,
            make_rule(
                "uji-lihat",
                "Packages",
                "Cache Lihat",
                "Library/Caches/Lihat",
                Level::Aman,
            ),
        )
        .unwrap();
        let mut app = tree_base_app(home.clone(), vec![item]);
        reopen_pane(&mut app);
        expand_row(&mut app, "Cache Lihat");
        (app, home)
    }

    fn column_of(text: &str, needle: &str) -> usize {
        let line = text
            .lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("{needle}:\n{text}"));
        line[..line.find(needle).unwrap()].chars().count()
    }

    #[test]
    fn preview_is_a_side_pane_that_follows_the_cursor() {
        let (mut app, _) = pane_app("pane-follow");
        open_preview(&mut app, "urut.txt");
        assert!(matches!(app.mode, Mode::List), "bukan popup");
        let shown = screen(&app);
        assert!(
            shown.contains("nomor-000") && shown.contains("data.bin"),
            "daftar tetap terlihat:\n{shown}"
        );
        assert!(
            column_of(&shown, " preview ") > column_of(&shown, " findings "),
            "{shown}"
        );
        for (needle, expected) in [("data.bin", "Binary file"), ("rilis.jks", "hidden")] {
            move_to_row(&mut app, needle, 120, 40);
            wait_preview(&mut app);
            let shown = screen(&app);
            assert!(
                shown.contains(expected) && !shown.contains("nomor-000"),
                "{needle}:\n{shown}"
            );
            assert!(!shown.contains("ISI-KEYSTORE"), "{shown}");
        }
        for needle in ["tautan", "Cache Lihat"] {
            move_to_row(&mut app, needle, 120, 40);
            wait_preview(&mut app);
            let shown = screen(&app);
            assert!(shown.contains("Highlight a file"), "{needle}:\n{shown}");
            assert!(!shown.contains("ISI-RAHASIA-LAYAR"), "symlink tidak diikuti:\n{shown}");
        }
        app.on_key(press(KeyCode::Esc));
        assert!(!screen(&app).contains(" preview "));
    }

    #[test]
    fn tab_moves_focus_to_the_preview_pane_to_scroll_it() {
        let (mut app, _) = pane_app("pane-focus");
        open_preview(&mut app, "urut.txt");
        assert!(screen(&app).contains("To preview"));
        let cursor = app.cursor;
        app.on_key(press(KeyCode::Tab));
        let shown = screen(&app);
        assert!(shown.contains("To list") && shown.contains("Close preview"), "{shown}");
        app.on_key(press(KeyCode::Down));
        app.on_key(press(KeyCode::Char(' ')));
        app.on_key(press(KeyCode::Char('y')));
        wait_preview(&mut app);
        let shown = screen(&app);
        assert!(!shown.contains("nomor-000") && shown.contains("nomor-001"), "{shown}");
        assert_eq!(app.cursor, cursor);
        assert!(app.chosen().is_empty());
        app.on_key(press(KeyCode::PageDown));
        assert!(!screen(&app).contains("nomor-001"));
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Up));
        assert_ne!(app.cursor, cursor);

        move_to_row(&mut app, "urut.txt", 120, 40);
        wait_preview(&mut app);
        let (buf, areas) = render_frame_sized(&app, 120, 40);
        let pane = areas.preview.expect("area pratinjau");
        assert!(rect_text(&buf, pane).contains("nomor-000") && pane.x >= areas.list.right());
        app.on_mouse(mouse(MouseEventKind::ScrollDown, pane.x + 2, pane.y + 6), &areas);
        assert!(!screen(&app).contains("nomor-000"));
        app.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), areas.list.x + 20, areas.list.y),
            &areas,
        );
        assert!(screen(&app).contains("To preview"));
    }

    #[test]
    fn preview_stays_next_to_the_chat_and_esc_closes_chat_first() {
        let mut app = chat_with_history("pane-chat");
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Char('?')));
        assert!(app.chat_focused(), "tombol chat dari daftar pindah ke chat");
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Enter));
        wait_preview(&mut app);
        let shown = sized(&app, 160, 40);
        assert!(shown.contains("nomor-000") && shown.contains("jawab-lama"), "{shown}");
        app.on_key(press(KeyCode::Esc));
        let shown = sized(&app, 160, 40);
        assert!(!app.chat_open && shown.contains("nomor-000"), "{shown}");
        app.on_key(press(KeyCode::Esc));
        assert!(!sized(&app, 160, 40).contains("nomor-000"));
        assert_eq!(app.chat.len(), 1);
    }

    #[test]
    fn preview_pane_is_readable_on_a_narrow_terminal() {
        let (mut app, _) = pane_app("pane-narrow");
        move_to_row(&mut app, "urut.txt", 70, 24);
        app.on_key(press(KeyCode::Enter));
        wait_preview(&mut app);
        let (buf, areas) = render_frame_sized(&app, 70, 24);
        let pane = areas.preview.expect("area pratinjau");
        assert!(
            pane.width >= 50 && pane.y > areas.list.y && pane.x == areas.list.x,
            "{pane:?}"
        );
        assert!(rect_text(&buf, pane).contains("nomor-000"));
        app.on_key(press(KeyCode::Tab));
        app.on_key(press(KeyCode::Down));
        let (buf, _) = render_frame_sized(&app, 70, 24);
        let text = rect_text(&buf, buf.area);
        assert!(!text.contains("nomor-000") && text.contains("Close preview"), "{text}");
        app.on_key(press(KeyCode::Esc));
        let (buf, areas) = render_frame_sized(&app, 70, 24);
        assert!(areas.preview.is_none() && rect_text(&buf, buf.area).contains("urut.txt"));
    }

    fn press_with(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn sized(app: &App, width: u16, height: u16) -> String {
        let (buf, _) = render_frame_sized(app, width, height);
        rect_text(&buf, buf.area)
    }

    #[test]
    fn preview_is_open_from_the_start_and_follows_without_enter() {
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        assert!(App::new(cfg, fake_home("baru-dibuka")).preview.is_some());
        let (mut app, _) = preview_app("default-open");
        app.on_key(press(KeyCode::Up));
        move_to_row(&mut app, "Cache Lihat", 120, 40);
        let shown = screen(&app);
        assert!(
            shown.contains(" preview ") && shown.contains("Highlight a file"),
            "{shown}"
        );
        assert!(shown.contains("Catatan Cache Lihat"), "info folder:\n{shown}");
        move_to_row(&mut app, "catatan.txt", 120, 40);
        wait_preview(&mut app);
        assert!(screen(&app).contains("ISI-RAHASIA-LAYAR"));
        app.on_key(press(KeyCode::Esc));
        assert!(!screen(&app).contains(" preview "));
        move_to_row(&mut app, "data.bin", 120, 40);
        assert!(!screen(&app).contains(" preview "), "sesudah Esc tidak muncul sendiri");
        open_preview(&mut app, "catatan.txt");
        assert!(screen(&app).contains("ISI-RAHASIA-LAYAR"));
    }

    fn chat_with_history(name: &str) -> App {
        let (mut app, _) = pane_app(name);
        app.cfg.ai.enabled = true;
        app.chat = vec![ai::Turn {
            item: "Cache".into(),
            question: "tanya-lama".into(),
            answer: "jawab-lama".into(),
            ok: true,
        }];
        move_to_row(&mut app, "urut.txt", 160, 40);
        wait_preview(&mut app);
        app.on_key(press(KeyCode::Char('?')));
        app
    }

    #[test]
    fn chat_opens_to_the_right_and_tab_cycles_the_three_panels() {
        let mut app = chat_with_history("three");
        for width in [160, 140] {
            let shown = sized(&app, width, 40);
            assert!(shown.contains("nomor-000") && shown.contains("jawab-lama"), "{shown}");
            let (list, pane, chat) = (
                column_of(&shown, " findings "),
                column_of(&shown, " preview "),
                column_of(&shown, " Claude chat"),
            );
            assert!(list < pane && pane < chat, "{width}: {shown}");
        }
        assert!(app.chat_focused());
        app.on_key(press(KeyCode::Tab));
        assert!(!app.chat_focused() && !app.pane_focused());
        assert!(sized(&app, 160, 40).contains("To preview"));
        let cursor = app.cursor;
        app.on_key(press(KeyCode::Tab));
        assert!(app.pane_focused());
        app.on_key(press(KeyCode::Down));
        let shown = sized(&app, 160, 40);
        assert!(shown.contains("To chat") && !shown.contains("nomor-000"), "{shown}");
        assert_eq!(app.cursor, cursor);
        app.on_key(press(KeyCode::Tab));
        assert!(app.chat_focused() && !app.pane_focused());
        app.on_key(press(KeyCode::Esc));
        let shown = sized(&app, 160, 40);
        assert!(!app.chat_open && shown.contains(" preview "), "{shown}");
        assert_eq!(app.chat.len(), 1);
    }

    #[test]
    fn medium_width_stacks_chat_under_the_preview() {
        let app = chat_with_history("stacked");
        let shown = sized(&app, 110, 40);
        assert!(shown.contains("nomor-000") && shown.contains("jawab-lama"), "{shown}");
        let row = |needle: &str| shown.lines().position(|l| l.contains(needle)).unwrap();
        assert!(row(" preview ") < row(" Claude chat"), "{shown}");
        assert_eq!(column_of(&shown, " preview "), column_of(&shown, " Claude chat"));
    }

    fn long_name_app(name: &str) -> (App, String) {
        let home = fake_home(name);
        let long = format!("awal-{}-UJUNG.log", "panjang-".repeat(14));
        write_bytes(&home.join("Library/Caches/Lebar").join(&long), 4096);
        let item = scan::scan_rule(
            &home,
            make_rule("lebar", "Packages", "Cache Lebar", "Library/Caches/Lebar", Level::Aman),
        )
        .unwrap();
        let mut app = tree_base_app(home, vec![item]);
        expand_row(&mut app, "Cache Lebar");
        move_to_row(&mut app, "awal-", 120, 40);
        (app, long)
    }

    #[test]
    fn long_names_scroll_sideways_while_the_columns_stay() {
        let (mut app, _) = long_name_app("hscroll");
        let list_row = |app: &App| {
            let (buf, areas) = render_frame_sized(app, 120, 40);
            (highlighted_list_row(&buf, areas.list), areas)
        };
        let (before, _) = list_row(&app);
        assert!(before.contains("awal-") && !before.contains("UJUNG"), "{before}");
        assert!(screen(&app).contains("Shift+←/→"));
        for _ in 0..80 {
            app.on_key(press_with(KeyCode::Right, KeyModifiers::SHIFT));
            list_row(&app);
        }
        let (after, areas) = list_row(&app);
        assert!(after.contains("UJUNG.log") && !after.contains("awal-"), "{after}");
        let fixed = |row: &str| {
            row.chars()
                .take(before.find("awal-").map_or(0, |i| before[..i].chars().count()) - 4)
                .collect::<String>()
        };
        assert_eq!(fixed(&before), fixed(&after), "centang, label, ukuran diam");
        assert!(app.focus == Focus::Findings, "Shift+panah tidak memindah panel");
        app.on_key(press_with(KeyCode::Left, KeyModifiers::SHIFT));
        assert!(
            !list_row(&app).0.contains("UJUNG.log"),
            "tidak ada gulir berlebih di ujung"
        );
        for _ in 0..80 {
            app.on_key(press_with(KeyCode::Left, KeyModifiers::SHIFT));
        }
        assert_eq!(list_row(&app).0, before);
        app.on_mouse(
            mouse(MouseEventKind::ScrollRight, areas.list.x + 30, areas.list.y + 1),
            &areas,
        );
        assert_ne!(list_row(&app).0, before);
        app.on_mouse(
            mouse(MouseEventKind::ScrollLeft, areas.list.x + 30, areas.list.y + 1),
            &areas,
        );
        assert_eq!(list_row(&app).0, before);
    }

    /// Claude tiruan: login kalau file `sudah-login` ada; `-p` mencatat prompt.
    #[cfg(unix)]
    fn gate_app(name: &str) -> (App, PathBuf) {
        let (mut app, home) = preview_app(name);
        let script = home.join("claude-tiruan");
        let body = format!(
            "#!/bin/sh\nif [ \"$1\" = -p ]; then cat >> '{h}/prompt.txt'; echo jawaban; exit 0; fi\nsleep 0.2\nif [ -f '{h}/sudah-login' ]; then echo '{{\"loggedIn\": true}}'; exit 0; fi\necho '{{\"loggedIn\": false}}'\nexit 1\n",
            h = home.display()
        );
        ai::write_test_script(&script, &body);
        app.cfg.ai.enabled = true;
        app.cfg.ai.share_listing = true;
        app.cfg.ai.command = script.to_string_lossy().into_owned();
        (app, home)
    }

    fn wait_status(app: &mut App) {
        for _ in 0..600 {
            app.tick();
            if app.checking.is_none() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("cek status tidak selesai");
    }

    fn type_and_enter(app: &mut App, text: &str) {
        for c in text.chars() {
            app.on_key(press(KeyCode::Char(c)));
        }
        app.on_key(press(KeyCode::Enter));
    }

    #[cfg(unix)]
    #[test]
    fn enter_is_blocked_until_claude_is_logged_in() {
        let (mut app, home) = gate_app("gate-login");
        app.on_key(press(KeyCode::Char('?')));
        wait_status(&mut app);
        assert_eq!(app.status, ai::Status::NotLoggedIn);
        for history in [false, true] {
            if history {
                app.chat = vec![ai::Turn {
                    item: "Cache".into(),
                    question: "lama".into(),
                    answer: "jawab-lama".into(),
                    ok: true,
                }];
                app.chat_input.clear();
                app.chat_cursor = 0;
            }
            type_and_enter(&mut app, "halo");
            assert!(app.pending.is_none() && app.pending_listed_rx.is_none());
            assert_eq!(app.chat_input, "halo", "teks tidak hilang");
            let shown = sized(&app, 160, 40);
            assert!(
                shown.contains("Not logged in") && shown.contains("another terminal"),
                "{shown}"
            );
            assert!(!shown.contains("Quit Sapu"), "{shown}");
            // Selama dicek ulang di latar belakang, tetap diblokir.
            assert!(app.checking.is_some(), "Enter memicu cek ulang");
            app.on_key(press(KeyCode::Enter));
            assert!(app.pending.is_none());
            wait_status(&mut app);
        }
        assert!(!home.join("prompt.txt").exists());

        fs::write(home.join("sudah-login"), "").unwrap();
        app.on_key(press(KeyCode::Enter));
        assert!(app.pending.is_none(), "Enter pertama hanya mengecek ulang");
        wait_status(&mut app);
        assert_eq!(app.status, ai::Status::Ready);
        assert!(!sized(&app, 160, 40).contains("Not logged in"));
        app.on_key(press(KeyCode::Enter));
        assert!(app.pending.is_some() && app.chat_input.is_empty());
    }

    #[test]
    fn enter_is_blocked_when_claude_is_missing_but_not_when_unsure() {
        let (mut app, _) = preview_app("gate-missing");
        app.cfg.ai.enabled = true;
        app.cfg.ai.command = "/nonexistent/sapujagat-no-claude".into();
        app.on_key(press(KeyCode::Char('?')));
        wait_status(&mut app);
        type_and_enter(&mut app, "halo");
        assert!(app.pending.is_none());
        assert_eq!(app.chat_input, "halo");
        let shown = sized(&app, 160, 40);
        assert!(
            shown.contains("not installed") && shown.contains("another terminal"),
            "{shown}"
        );
        wait_status(&mut app);
        for status in [ai::Status::Unknown, ai::Status::Checking] {
            app.status = status;
            app.pending = None;
            app.chat_input.clear();
            app.chat_cursor = 0;
            type_and_enter(&mut app, "halo");
            assert!(app.pending.is_some(), "{status:?} tidak diblokir");
        }
    }

    fn cargo_package_version() -> String {
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct Manifest {
            package: Package,
        }
        #[derive(Deserialize)]
        struct Package {
            version: String,
        }

        let manifest: Manifest =
            toml::from_str(include_str!("../Cargo.toml")).expect("Cargo.toml must have a valid [package] version");
        manifest.package.version
    }

    fn header_version_app(name: &str) -> App {
        let home = fake_home(name);
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let mut app = App::new(cfg, home);
        while app.scanning.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        app
    }

    #[test]
    fn header_starts_with_name_and_cargo_package_version() {
        let version = cargo_package_version();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));

        let app = header_version_app("header-version");
        let header = header_line_text(&app);
        let expected = format!(" Sapu Jagat v{version} ");
        assert!(
            header.starts_with(&expected),
            "header row must start with {expected:?}, got: {header:?}"
        );
    }

    #[test]
    fn header_version_is_not_hardcoded_in_non_test_source() {
        let version = cargo_package_version();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));

        for (path, content) in [
            ("src/ui.rs", include_str!("ui.rs")),
            ("src/app.rs", include_str!("app.rs")),
            ("src/main.rs", include_str!("main.rs")),
        ] {
            let non_test = content.split_once("mod tests {").map_or(content, |(head, _)| head);
            assert!(
                !non_test.contains(&version),
                "{path} must not contain hardcoded version {version:?} outside tests"
            );
        }

        let app = header_version_app("header-version-source");
        let header = header_line_text(&app);
        let expected = format!(" Sapu Jagat v{version} ");
        assert!(
            header.starts_with(&expected),
            "header row must render version from Cargo.toml ({expected:?}), got: {header:?}"
        );
    }

    #[test]
    fn header_shows_version_and_live_run_across_widths() {
        let version = cargo_package_version();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));

        let mut app = header_version_app("header-version-widths");
        app.dry_run = false;
        app.cfg.ai.enabled = true;
        app.status = ai::Status::Unknown;

        let expected_title = format!(" Sapu Jagat v{version} ");
        for width in [80u16, 100, 140] {
            let (buf, _) = render_frame_sized(&app, width, 30);
            let header = row_text(
                &buf,
                ratatui::layout::Rect {
                    x: 0,
                    y: 0,
                    width: buf.area.width,
                    height: 1,
                },
                0,
            );
            assert!(
                header.contains(&expected_title),
                "width={width}: header must contain {expected_title:?}, got: {header:?}"
            );
            assert!(
                header.contains("LIVE RUN"),
                "width={width}: header must fully display 'LIVE RUN', got: {header:?}"
            );
            if width >= 100 {
                assert!(
                    header.contains("Claude: status unknown"),
                    "width={width}: header must display 'Claude: status unknown', got: {header:?}"
                );
            }
        }
    }

    #[test]
    fn header_compacts_on_80_cols_and_keeps_full_label_when_wide() {
        let mut app = header_version_app("header-compact-80");
        let gib = 1024u64 * 1024 * 1024;
        let home = app.home.clone();
        app.items = vec![
            make_item(&home, "big-1", "Packages", "Big Cache 1", 15 * gib),
            make_item(&home, "big-2", "System", "Big Cache 2", (88 * gib) / 10),
        ];
        app.selected.clear();
        for item in &app.items {
            app.selected.insert(item.rule.id.clone());
        }
        app.dry_run = false;
        app.cfg.ai.enabled = true;
        app.status = ai::Status::Missing;

        let render_header = |width: u16| {
            let (buf, _) = render_frame_sized(&app, width, 30);
            row_text(
                &buf,
                ratatui::layout::Rect {
                    x: 0,
                    y: 0,
                    width: buf.area.width,
                    height: 1,
                },
                0,
            )
        };

        let expected_title = format!(" Sapu Jagat v{}", env!("CARGO_PKG_VERSION"));
        let narrow = render_header(80);
        for part in [
            expected_title.as_str(),
            "found 23.8 GB",
            "selected 23.8 GB",
            "LIVE RUN",
            "AI: not installed",
            "not installed",
        ] {
            assert!(
                narrow.contains(part),
                "width=80: header must contain {part:?}, got: {narrow:?}"
            );
        }

        let wide = render_header(140);
        assert!(
            wide.contains("Claude: not installed"),
            "width=140: header must contain 'Claude: not installed', got: {wide:?}"
        );
    }

    #[test]
    fn app_new_does_not_start_update_check() {
        let home = fake_home("update-new-no-check");
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.update.check = true;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let mut app = App::new(cfg, home);
        while app.scanning.is_some() {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(app.update_available.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn start_update_check_with_populates_update_available_via_tick_without_blocking() {
        use std::time::Instant;

        let mut app = header_version_app("update-app-ok");
        app.cfg.update.check = true;
        let script = app.home.join("fake-curl.sh");
        let body = "#!/bin/sh\n\
                    sleep 0.15\n\
                    printf '%s\\n' 'https://github.com/yumtaufikhidayat/sapujagat/releases/tag/v99.0.0'\n";
        ai::write_test_script(&script, body);

        let start = Instant::now();
        app.start_update_check_with(&script.display().to_string());
        assert!(
            start.elapsed() < Duration::from_millis(120),
            "start_update_check_with must not block the caller"
        );

        let tick_start = Instant::now();
        app.tick();
        assert!(
            tick_start.elapsed() < Duration::from_millis(100),
            "tick must poll update check without blocking"
        );

        for _ in 0..300 {
            app.tick();
            if app.update_available.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.update_available.as_deref(), Some("99.0.0"));
    }

    #[cfg(unix)]
    #[test]
    fn start_update_check_with_does_nothing_when_update_check_disabled() {
        let mut app = header_version_app("update-app-disabled");
        app.cfg.update.check = false;
        let marker = app.home.join("ran");
        let script = app.home.join("fake-curl.sh");
        let esc = |s: &str| s.replace('\'', "'\\''");
        let body = format!(
            "#!/bin/sh\n\
             printf '1' > '{marker}'\n\
             printf '%s\\n' 'https://github.com/yumtaufikhidayat/sapujagat/releases/tag/v99.0.0'\n",
            marker = esc(&marker.display().to_string()),
        );
        ai::write_test_script(&script, &body);

        app.start_update_check_with(&script.display().to_string());
        for _ in 0..40 {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(app.update_available.is_none());
        assert!(
            !marker.exists(),
            "curl command must not run when [update] check = false"
        );
    }

    #[cfg(unix)]
    #[test]
    fn start_update_check_with_failures_keep_update_available_none() {
        let mut app = header_version_app("update-app-fail");
        app.cfg.update.check = true;
        let marker = app.home.join("ran");
        let script = app.home.join("fake-curl-fail.sh");
        let esc = |s: &str| s.replace('\'', "'\\''");
        let body = format!(
            "#!/bin/sh\n\
             printf '1' > '{marker}'\n\
             exit 6\n",
            marker = esc(&marker.display().to_string()),
        );
        ai::write_test_script(&script, &body);

        app.start_update_check_with(&script.display().to_string());
        for _ in 0..200 {
            app.tick();
            if marker.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(marker.exists(), "failing curl command should have been invoked");
        for _ in 0..20 {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(app.update_available.is_none());

        app.start_update_check_with("/nonexistent/sapujagat-no-curl");
        for _ in 0..20 {
            app.tick();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(app.update_available.is_none());
    }
}
