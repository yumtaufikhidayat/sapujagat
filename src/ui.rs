use crate::ai;
use crate::app::{App, Focus, Mode, PreviewPane, ReportView, ALL};
use crate::config::{Keys, Theme};
use crate::preview;
use crate::rules::Level;
use crate::scan::human;
use crate::tree::{tilde_path, ConfirmTarget, EntryKind, TreeRowKind};
use ratatui::layout::{Constraint, Flex, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;
use std::cell::Cell;

struct Palette {
    text: Color,
    muted: Color,
    accent: Color,
    safe: Color,
    check: Color,
    never: Color,
}

fn palette(theme: &Theme) -> Palette {
    let rgb = |v: u32| Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    let mut p = match theme.preset.as_str() {
        "gruvbox" => Palette {
            text: rgb(0xebdbb2),
            muted: rgb(0x928374),
            accent: rgb(0x83a598),
            safe: rgb(0xb8bb26),
            check: rgb(0xfabd2f),
            never: rgb(0xfb4934),
        },
        "terminal" => Palette {
            text: Color::Reset,
            muted: Color::DarkGray,
            accent: Color::Cyan,
            safe: Color::Green,
            check: Color::Yellow,
            never: Color::Red,
        },
        _ => Palette {
            text: rgb(0xcdd6f4),
            muted: rgb(0x7f849c),
            accent: rgb(0x89b4fa),
            safe: rgb(0xa6e3a1),
            check: rgb(0xf9e2af),
            never: rgb(0xf38ba8),
        },
    };
    if let Some(c) = theme.accent.as_deref().and_then(|a| a.parse().ok()) {
        p.accent = c;
    }
    p
}

/// Posisi sidebar, daftar, dan panel chat, dipakai juga untuk klik mouse.
/// Kolom awal nama di panel temuan; centang, label, dan ukuran di kirinya tidak ikut digeser.
pub const NAME_COLUMN: usize = 24;
/// Mulai lebar ini temuan, pratinjau, dan chat berjajar; di bawahnya chat di bawah pratinjau.
const THREE_COLUMN_WIDTH: u16 = 140;

/// Posisi panel.
pub struct Areas {
    pub sidebar: Rect,
    pub sidebar_offset: usize,
    pub list: Rect,
    pub list_offset: usize,
    pub chat: Option<Rect>,
    pub preview: Option<Rect>,
}

fn block<'a>(title: impl Into<Line<'a>>, p: &Palette) -> Block<'a> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(p.muted)
        .title(title)
}

fn panel_block<'a>(title: &'a str, focused: bool, p: &Palette) -> Block<'a> {
    if focused {
        Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(p.accent)
            .title(Line::from(Span::from(title).fg(p.accent).bold()))
    } else {
        block(title, p)
    }
}

fn highlight_style(focused: bool, p: &Palette) -> Style {
    if focused {
        Style::new()
            .fg(p.accent)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else {
        Style::new()
            .fg(p.muted)
            .add_modifier(Modifier::DIM | Modifier::REVERSED)
    }
}

pub fn draw(f: &mut Frame, app: &App) -> Areas {
    app.set_layout_width(f.area().width);
    let p = palette(&app.cfg.theme);
    let wide_chat = app.chat_open && app.wide_chat();
    let chat_focused = app.chat_focused();
    // Daftar tombol turun baris kalau terminalnya sempit.
    let help = footer_lines(app, wide_chat, chat_focused, usize::from(f.area().width), p.accent);
    let header_height = if app.update_available.is_some() { 3 } else { 2 };
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(header_height),
        Constraint::Min(8),
        Constraint::Length(u16::try_from(help.len()).unwrap_or(1)),
    ])
    .areas(f.area());
    // Lebar: temuan | pratinjau | chat. Sempit: pratinjau pindah ke bawah daftar.
    let pane_side = app.preview.is_some() && app.wide_chat();
    let (left_area, pane_side_area, side_chat_area) = if pane_side && wide_chat {
        if f.area().width >= THREE_COLUMN_WIDTH {
            let [left, pane, chat] = Layout::horizontal([
                Constraint::Min(0),
                Constraint::Percentage(28),
                Constraint::Percentage(30),
            ])
            .areas(body);
            (left, Some(pane), Some(chat))
        } else {
            let [left, side] = Layout::horizontal([Constraint::Min(0), Constraint::Percentage(38)]).areas(body);
            let [pane, chat] = Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(side);
            (left, Some(pane), Some(chat))
        }
    } else if pane_side || wide_chat {
        let [left, side] = Layout::horizontal([Constraint::Min(0), Constraint::Percentage(38)]).areas(body);
        (left, pane_side.then_some(side), wide_chat.then_some(side))
    } else {
        (body, None, None)
    };
    let [sidebar, main] = Layout::horizontal([Constraint::Length(16), Constraint::Min(30)]).areas(left_area);

    let color = |l: Level| match l {
        Level::Aman => p.safe,
        Level::Cek => p.check,
        Level::Jangan => p.never,
        Level::Manual => p.accent,
    };

    let visible = app.visible();
    let tree_rows = app.tree_rows();
    let selected_row = tree_rows.get(app.cursor);

    let (detail_text, detail_height, detail_wrap) = match selected_row {
        Some(row) if matches!(row.kind, TreeRowKind::Child { .. }) => {
            if let (
                Some(item),
                TreeRowKind::Child {
                    path,
                    bytes,
                    unreadable,
                    entry_kind,
                    ..
                },
            ) = (visible.get(row.item_idx), &row.kind)
            {
                let inner_w = usize::from(main.width.saturating_sub(2)).max(1);
                let shown = tilde_path(&app.home, path);
                let mut lines = vec![Line::from(
                    Span::from(item.rule.level.label()).fg(color(item.rule.level)).bold(),
                )];
                lines.extend(
                    wrap_chars(&shown, inner_w)
                        .into_iter()
                        .map(|l| Line::from(l).fg(p.text)),
                );
                let partial = if *unreadable { "+" } else { "" };
                let size_line = match entry_kind {
                    EntryKind::Symlink => format!("Size: {}{partial} (symlink)", human(*bytes)),
                    _ => format!("Size: {}{partial}", human(*bytes)),
                };
                lines.push(Line::from(size_line).fg(p.muted));
                let needed = u16::try_from(lines.len()).unwrap_or(6).saturating_add(2);
                let max_h = main.height.saturating_sub(5).max(3);
                (lines, needed.max(8).min(max_h), false)
            } else {
                (Vec::new(), 8, true)
            }
        }
        _ => {
            let lines = app.current().map_or_else(Vec::new, |i| {
                let mut lines = vec![
                    Line::from(Span::from(i.rule.level.label()).fg(color(i.rule.level)).bold()),
                    Line::from(i.rule.note.clone()).fg(p.text),
                ];
                lines.extend(i.roots.iter().map(|r| Line::from(tilde_path(&app.home, r)).fg(p.muted)));
                if i.unreadable {
                    lines.push(Line::from("+ some entries could not be read; actual size may be larger").fg(p.muted));
                }
                lines
            });
            (lines, 8, true)
        }
    };

    let pane_below = app.preview.is_some() && !app.wide_chat();
    let lower = if pane_below { main.height / 2 } else { detail_height };
    let [list, detail] = Layout::vertical([Constraint::Min(5), Constraint::Length(lower)]).areas(main);

    let mut header_lines = vec![
        header_line(app, usize::from(header.width), &p),
        disk_line(app, usize::from(header.width), &p),
    ];
    if let Some(version) = app.update_available.as_deref() {
        header_lines.push(update_line(version, usize::from(header.width), &p));
    }
    f.render_widget(Paragraph::new(header_lines), header);

    let categories: Vec<ListItem> = app
        .categories()
        .into_iter()
        .map(|c| {
            let bytes: u64 = app
                .items
                .iter()
                .filter(|i| c == ALL || i.rule.category == c)
                .map(|i| i.bytes)
                .sum();
            ListItem::new(vec![Line::from(c).fg(p.text), Line::from(human(bytes)).fg(p.muted)])
        })
        .collect();
    let mut side_state = ListState::default().with_selected(Some(app.category));
    let other_focused = chat_focused || app.pane_focused();
    let side_focused = !other_focused && app.focus == Focus::Categories;
    let side = List::new(categories)
        .block(panel_block(" categories ", side_focused, &p))
        .highlight_style(highlight_style(side_focused, &p));
    f.render_stateful_widget(side, sidebar, &mut side_state);

    let mut lines: Vec<(Line, usize)> = tree_rows
        .iter()
        .filter_map(|row| {
            let item = visible.get(row.item_idx)?;
            let level = item.rule.level;
            let mark = app.row_mark(item, row);
            let line = match &row.kind {
                TreeRowKind::Finding { open } => {
                    let partial = if item.unreadable { "+" } else { " " };
                    let marker = if *open { "▾" } else { "▸" };
                    Line::from(vec![
                        Span::from(format!("{} ", mark.as_str())).fg(p.text),
                        Span::from(format!("{:<9}", level.label())).fg(color(level)),
                        Span::from(format!("{:>9}{partial} ", human(item.bytes))).fg(p.text),
                        Span::from(format!("{marker} ")).fg(p.text),
                        Span::from(item.rule.name.clone()).fg(p.text),
                    ])
                }
                TreeRowKind::Child {
                    name,
                    bytes,
                    unreadable,
                    entry_kind,
                    open,
                    ..
                } => {
                    let partial = if *unreadable { "+" } else { " " };
                    let indent = "  ".repeat(row.depth);
                    let mut spans = vec![
                        Span::from(format!("{} ", mark.as_str())).fg(p.text),
                        Span::from(format!("{:<9}", level.label())).fg(color(level)),
                        Span::from(format!("{:>9}{partial} ", human(*bytes))).fg(p.text),
                        Span::raw(indent),
                    ];
                    match entry_kind {
                        EntryKind::Dir => {
                            let marker = if *open { "▾" } else { "▸" };
                            spans.push(Span::from(format!("{marker} ")).fg(p.text));
                            spans.push(Span::from(format!("{name}/")).fg(p.text));
                        }
                        EntryKind::File => {
                            spans.push(Span::raw("  "));
                            spans.push(Span::from(name.clone()).fg(p.text));
                        }
                        EntryKind::Symlink => {
                            spans.push(Span::raw("  "));
                            spans.push(Span::from(name.clone()).fg(p.text));
                            spans.push(Span::from(" (symlink)").fg(p.muted));
                        }
                    }
                    Line::from(spans)
                }
                TreeRowKind::Status(msg) => {
                    let indent = "  ".repeat(row.depth);
                    Line::from(vec![
                        Span::raw(" ".repeat(24)),
                        Span::raw(indent),
                        Span::raw("  "),
                        Span::from(*msg).fg(p.muted),
                    ])
                }
            };
            let fixed = if matches!(row.kind, TreeRowKind::Status(_)) {
                1
            } else {
                3
            };
            Some((line, fixed))
        })
        .collect();
    let rows: Vec<ListItem> = scroll_names(&mut lines, usize::from(list.width.saturating_sub(2)), &app.hscroll)
        .map(ListItem::new)
        .collect();
    let selected = (!rows.is_empty()).then_some(app.cursor.min(rows.len().saturating_sub(1)));
    let mut list_state = ListState::default().with_selected(selected);
    let empty = rows.is_empty() && app.scanning.is_none();
    let list_focused = !other_focused && app.focus == Focus::Findings;
    let widget = List::new(rows)
        .block(panel_block(" findings ", list_focused, &p))
        .highlight_style(highlight_style(list_focused, &p));
    f.render_stateful_widget(widget, list, &mut list_state);
    if empty {
        let inner = Rect {
            x: list.x + 2,
            y: list.y + 1,
            width: list.width.saturating_sub(4),
            height: 1,
        };
        f.render_widget(Paragraph::new("Nothing to clean.").fg(p.muted), inner);
    }

    let pane_area = app.preview.is_some().then(|| pane_side_area.unwrap_or(detail));
    let pane_fallback = detail_text.clone();
    if !pane_below {
        let detail_widget = if detail_wrap {
            Paragraph::new(detail_text)
                .wrap(Wrap { trim: true })
                .block(block(" details ", &p))
        } else {
            Paragraph::new(detail_text).block(block(" details ", &p))
        };
        f.render_widget(detail_widget, detail);
    }

    f.render_widget(Paragraph::new(help), footer);

    let mut chat_area = side_chat_area;
    if let (Some(pane), Some(area)) = (&app.preview, pane_area) {
        draw_preview(f, pane, area, app.pane_focused(), pane_fallback, &p);
    }
    if let Some(area) = side_chat_area {
        draw_chat(f, app, area, true, chat_focused, &p);
    }

    match &app.mode {
        Mode::Confirm {
            rules,
            computing,
            scroll,
            max_scroll,
            page,
            ..
        } => {
            // Dibungkus pada lebar maksimal dulu, lalu dialog disusutkan mengikuti isinya.
            let width = usize::from(dialog_max(f.area()).0.saturating_sub(2));
            let (instruction, y_label) = if app.dry_run {
                ("DRY-RUN: nothing will be moved.", "simulate")
            } else {
                ("Folder contents below will be moved to Trash.", "proceed")
            };
            let mut top_lines: Vec<Line> = wrap(instruction, width).into_iter().map(Line::from).collect();
            top_lines.extend(key_hint_lines(
                &[("y", y_label), ("other key", "cancel")],
                width,
                p.accent,
            ));
            let top_height = u16::try_from(top_lines.len() + 1).unwrap_or(2);

            let mut body_lines: Vec<Line> = Vec::new();
            if computing.is_some() {
                body_lines.push(Line::from("Calculating...").fg(p.muted));
            } else {
                for (idx, rule) in rules.iter().enumerate() {
                    if idx > 0 {
                        body_lines.push(Line::default());
                    }
                    let header = format!("{}  {}  {}", rule.level.label(), human(rule.bytes), rule.name);
                    body_lines.extend(
                        wrap(&header, width)
                            .into_iter()
                            .map(|l| Line::from(l).fg(color(rule.level))),
                    );
                    if !rule.roots.is_empty() {
                        let total_top = rule.roots.len() + rule.targets.len();
                        for (r_idx, root) in rule.roots.iter().enumerate() {
                            let last_root = r_idx + 1 == total_top;
                            let (branch, cont) = if last_root {
                                ("└─ ", "   ")
                            } else {
                                ("├─ ", "│  ")
                            };
                            let root_text = format!("{}  {}", root.path, human(root.bytes));
                            push_tree_line(&mut body_lines, branch, cont, &root_text, width, p.text);
                            let child_base = if last_root { "   " } else { "│  " };
                            for (t_idx, target) in root.targets.iter().enumerate() {
                                let last_t = t_idx + 1 == root.targets.len();
                                let t_branch = if last_t { "└─ " } else { "├─ " };
                                let t_cont = if last_t { "   " } else { "│  " };
                                let prefix = format!("{child_base}{t_branch}");
                                let cont_p = format!("{child_base}{t_cont}");
                                let (text, fg) = format_confirm_target(target, &p);
                                push_tree_line(&mut body_lines, &prefix, &cont_p, &text, width, fg);
                            }
                        }
                        for (t_idx, target) in rule.targets.iter().enumerate() {
                            let last_t = t_idx + 1 == rule.targets.len();
                            let (branch, cont) = if last_t {
                                ("└─ ", "   ")
                            } else {
                                ("├─ ", "│  ")
                            };
                            let (text, fg) = format_confirm_target(target, &p);
                            push_tree_line(&mut body_lines, branch, cont, &text, width, fg);
                        }
                    } else {
                        for (t_idx, target) in rule.targets.iter().enumerate() {
                            let last_t = t_idx + 1 == rule.targets.len();
                            let (branch, cont) = if last_t {
                                ("└─ ", "   ")
                            } else {
                                ("├─ ", "│  ")
                            };
                            let (text, fg) = format_confirm_target(target, &p);
                            push_tree_line(&mut body_lines, branch, cont, &text, width, fg);
                        }
                    }
                }
            }

            let total = body_lines.len();
            let mut bottom_lines = key_hint_lines(&[("↑/↓", "scroll"), ("PgUp/PgDn", "scroll")], width, p.accent);
            let base_bottom = bottom_lines.len();
            let widest = top_lines
                .iter()
                .chain(&body_lines)
                .chain(&bottom_lines)
                .map(Line::width)
                .max()
                .unwrap_or(0);
            let area = dialog_area(f.area(), widest, usize::from(top_height) + total + base_bottom);
            f.render_widget(Clear, area);
            let frame = block(" confirm ", &p);
            let inner = frame.inner(area);
            f.render_widget(frame, area);
            let width = usize::from(inner.width);
            let avail = usize::from(inner.height).saturating_sub(usize::from(top_height) + base_bottom);
            let counter_sep = "   ";
            let counter_extra = if total > avail && avail > 0 {
                let probe = format!("({total}-{total}/{total})");
                let last_w = bottom_lines.last().map_or(0, Line::width);
                last_w + counter_sep.len() + Line::from(probe.as_str()).width() > width
            } else {
                false
            };
            let bottom_height = u16::try_from(base_bottom + usize::from(counter_extra)).unwrap_or(1);

            let [top, middle, bottom] = Layout::vertical([
                Constraint::Length(top_height),
                Constraint::Min(1),
                Constraint::Length(bottom_height),
            ])
            .areas(inner);

            let height = usize::from(middle.height);
            let max = total.saturating_sub(height);
            let offset = scroll.get().min(max);
            scroll.set(offset);
            max_scroll.set(Some(max));
            page.set(height.max(1));

            let visible: Vec<Line> = body_lines.into_iter().skip(offset).take(height).collect();
            if total > height && height > 0 {
                let counter = format!("({}-{}/{})", offset + 1, (offset + height).min(total), total);
                let counter_w = Line::from(counter.as_str()).width();
                match bottom_lines.last_mut() {
                    Some(last) if !counter_extra && last.width() + counter_sep.len() + counter_w <= width => {
                        last.spans.push(Span::raw(counter_sep));
                        last.spans.push(Span::from(counter).fg(p.muted));
                    }
                    _ => bottom_lines.push(Line::from(Span::from(counter).fg(p.muted))),
                }
            }

            f.render_widget(Paragraph::new(top_lines), top);
            f.render_widget(Paragraph::new(visible), middle);
            f.render_widget(Paragraph::new(bottom_lines), bottom);
        }
        Mode::Report(view) => draw_report(f, view, &p),
        Mode::Ask { .. } if !wide_chat => {
            let above_footer = Rect {
                height: footer.y.saturating_sub(f.area().y),
                ..f.area()
            };
            let area = centered(above_footer, 80, 80);
            draw_chat(f, app, area, false, true, &p);
            chat_area = Some(area);
        }
        Mode::List | Mode::Ask { .. } => {}
    }

    Areas {
        sidebar,
        sidebar_offset: side_state.offset(),
        list,
        list_offset: list_state.offset(),
        chat: chat_area,
        preview: pane_area,
    }
}

/// Potong `skip` kolom pertama dari nama di tiap baris. `fixed` = jumlah span yang tidak digeser.
fn scroll_names<'a>(
    lines: &mut Vec<(Line<'a>, usize)>,
    width: usize,
    offset: &Cell<usize>,
) -> impl Iterator<Item = Line<'a>> {
    let available = width.saturating_sub(NAME_COLUMN);
    let max = lines
        .iter()
        .map(|(line, fixed)| line.spans.iter().skip(*fixed).map(Span::width).sum::<usize>())
        .map(|w| w.saturating_sub(available))
        .max()
        .unwrap_or(0);
    let skip = offset.get().min(max);
    offset.set(skip);
    std::mem::take(lines).into_iter().map(move |(mut line, fixed)| {
        let mut left = skip;
        for span in line.spans.iter_mut().skip(fixed) {
            let mut cut = 0;
            for c in span.content.chars() {
                if left == 0 {
                    break;
                }
                left = left.saturating_sub(char_width(c));
                cut += c.len_utf8();
            }
            if cut > 0 {
                span.content = span.content[cut..].to_string().into();
            }
        }
        line
    })
}

fn draw_preview(f: &mut Frame, pane: &PreviewPane, area: Rect, focused: bool, fallback: Vec<Line>, p: &Palette) {
    f.render_widget(Clear, area);
    let frame = panel_block(" preview ", focused, p);
    let inner = frame.inner(area);
    f.render_widget(frame, area);
    let width = usize::from(inner.width).max(1);
    if pane.path.is_empty() {
        // Bukan file: tampilkan penjelasan baris yang disorot dan petunjuk.
        let mut lines = fallback;
        lines.push(Line::default());
        lines.push(Line::from("Highlight a file to preview its contents.").fg(p.muted));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }
    let (info, body) = preview_text(&pane.path, pane.content.as_ref());
    let top: Vec<Line> = info
        .iter()
        .flat_map(|l| chunk(l, width))
        .map(|l| Line::from(l).fg(p.muted))
        .collect();
    let top_height = u16::try_from(top.len() + 1).unwrap_or(2);
    let [head, middle] = Layout::vertical([Constraint::Length(top_height), Constraint::Min(0)]).areas(inner);
    f.render_widget(Paragraph::new(top), head);
    let height = usize::from(middle.height);
    let lines: Vec<String> = body.iter().flat_map(|l| chunk(l, width)).collect();
    let max = lines.len().saturating_sub(height);
    let offset = pane.scroll.get().min(max);
    pane.scroll.set(offset);
    pane.max_scroll.set(max);
    pane.page.set(height.max(1));
    let shown: Vec<Line> = lines
        .into_iter()
        .skip(offset)
        .take(height)
        .map(|l| Line::from(l).fg(p.text))
        .collect();
    f.render_widget(Paragraph::new(shown), middle);
}

/// Baris keterangan dan isi untuk panel pratinjau.
fn preview_text(path: &str, content: Option<&preview::Preview>) -> (Vec<String>, Vec<String>) {
    let mut info = vec![path.to_string()];
    let Some(c) = content else {
        return (info, vec!["Loading...".into()]);
    };
    let (kind, body) = match &c.body {
        preview::Body::Text { lines, truncated } => {
            if *truncated {
                info.push(format!(
                    "Truncated: showing only the first {}.",
                    human(preview::LIMIT as u64)
                ));
            }
            ("Text", lines.clone())
        }
        preview::Body::Binary => ("Binary file", vec!["Binary file contents are not shown.".into()]),
        preview::Body::Hidden(why) => ("Secret", vec![format!("Contents hidden: {why}.")]),
        preview::Body::Refused(why) => ("-", vec![format!("Cannot preview: {why}.")]),
    };
    if !c.modified.is_empty() {
        info.insert(
            1,
            format!("Type: {kind}  Size: {}  Modified: {}", human(c.bytes), c.modified),
        );
    }
    (info, body)
}

/// Potong per lebar layar tanpa membuang spasi, supaya indentasi file tetap terlihat.
fn chunk(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let (mut line, mut used) = (String::new(), 0);
    for c in text.chars() {
        let w = char_width(c);
        if used + w > width && !line.is_empty() {
            out.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push(c);
        used += w;
    }
    out.push(line);
    out
}

fn level_count_spans(app: &App, p: &Palette) -> Vec<Span<'static>> {
    let mut safe = 0usize;
    let mut keep = 0usize;
    let mut review = 0usize;
    for item in &app.items {
        match item.rule.level {
            Level::Aman => safe += 1,
            Level::Jangan => keep += 1,
            Level::Cek => review += 1,
            Level::Manual => {}
        }
    }
    vec![
        Span::from(format!("SAFE {safe}")).fg(p.safe),
        Span::raw("  "),
        Span::from(format!("KEEP {keep}")).fg(p.never),
        Span::raw("  "),
        Span::from(format!("REVIEW {review}")).fg(p.check),
    ]
}

fn header_line(app: &App, width: usize, p: &Palette) -> Line<'static> {
    let total: u64 = app.items.iter().map(|i| i.bytes).sum();
    let chosen: u64 = app.selected_bytes();
    let total_s = human(total);
    let chosen_s = human(chosen);

    let build = |compact: bool| -> Line<'static> {
        let sep = if compact { " " } else { "  " };
        let mut head = vec![
            Span::from(" Sapu Jagat").fg(p.accent).bold(),
            Span::from(concat!(" v", env!("CARGO_PKG_VERSION"), " ")).fg(p.muted),
            Span::from(if compact {
                format!("found {total_s} selected {chosen_s} ")
            } else {
                format!(" found {total_s}  selected {chosen_s} ")
            })
            .fg(p.text),
            if app.dry_run {
                Span::from(" DRY-RUN ").fg(Color::Black).bg(p.safe)
            } else {
                Span::from(" LIVE RUN ").fg(Color::Black).bg(p.never)
            },
        ];
        if app.scanning.is_some() {
            head.push(Span::from(format!("{sep}scanning...")).fg(p.muted));
        }
        if app.cfg.ai.enabled {
            let color = match app.status {
                ai::Status::Ready => p.safe,
                ai::Status::NotLoggedIn | ai::Status::Missing => p.never,
                ai::Status::Checking | ai::Status::Unknown => p.muted,
            };
            let label = app.status.label();
            let status = if compact {
                label
                    .strip_prefix("Claude: ")
                    .map_or_else(|| label.to_string(), |rest| format!("AI: {rest}"))
            } else {
                label.to_string()
            };
            head.push(Span::from(format!("{sep}{status}")).fg(color));
        }
        Line::from(head)
    };

    let full = build(false);
    if full.width() <= width {
        full
    } else {
        build(true)
    }
}

fn disk_line(app: &App, width: usize, p: &Palette) -> Line<'static> {
    let Some(disk) = app.disk else {
        let label = if app.disk_loading() {
            " disk: loading..."
        } else {
            " disk: unavailable"
        };
        let mut spans = vec![Span::from(label).fg(p.muted), Span::raw("  ")];
        spans.extend(level_count_spans(app, p));
        return Line::from(spans);
    };
    let used = disk.used();
    let pct = if disk.total == 0 {
        0u8
    } else {
        let n = (u128::from(used) * 100 + u128::from(disk.total) / 2) / u128::from(disk.total);
        u8::try_from(n.min(100)).unwrap_or(100)
    };
    let bar_color = if pct >= 90 {
        p.never
    } else if pct >= 80 {
        p.check
    } else {
        p.safe
    };
    let used_s = human(used);
    let total_s = human(disk.total);
    let free_s = human(disk.free);
    let pct_s = format!("{pct}%");

    let build = |bar_w: usize, ratio: Option<String>, free_sep: Option<&str>, counts: bool| -> Line<'static> {
        let mut spans = vec![Span::from(" disk ").fg(p.muted)];
        if bar_w > 0 {
            let filled = ((usize::from(pct) * bar_w + 50) / 100).min(bar_w);
            let empty = bar_w - filled;
            spans.push(Span::from("[").fg(p.muted));
            spans.push(Span::from("█".repeat(filled)).fg(bar_color));
            spans.push(Span::from("░".repeat(empty)).fg(p.muted));
            spans.push(Span::from("]").fg(p.muted));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::from(pct_s.clone()).fg(bar_color));
        if let Some(r) = ratio {
            spans.push(Span::from(r).fg(p.text));
        }
        if let Some(sep) = free_sep {
            spans.push(Span::from(format!("{sep}free {free_s}")).fg(p.text));
        }
        if counts {
            spans.push(Span::raw("  "));
            spans.extend(level_count_spans(app, p));
        }
        Line::from(spans)
    };

    [
        build(10, Some(format!("  used {used_s} / {total_s}")), Some("  "), true),
        build(10, Some(format!("  {used_s} / {total_s}")), Some("  "), true),
        build(6, Some(format!(" {used_s}/{total_s}")), Some(" "), true),
        build(4, Some(format!(" {used_s}/{total_s}")), Some(" "), true),
        build(6, None, Some(" "), true),
        build(0, None, Some(" "), true),
        build(10, None, Some("  "), false),
        build(0, None, Some("  "), false),
    ]
    .into_iter()
    .find(|line| line.width() <= width)
    .unwrap_or_else(|| build(0, None, None, false))
}

fn update_line(version: &str, width: usize, p: &Palette) -> Line<'static> {
    const URL: &str = "github.com/yumtaufikhidayat/sapujagat/releases/latest";
    let build = |prefix: &str, url: Option<String>| -> Line<'static> {
        let mut spans = vec![
            Span::from(prefix.to_string()).fg(p.accent).bold(),
            Span::from(format!("v{version}")).fg(p.safe).bold(),
        ];
        if let Some(u) = url {
            spans.push(Span::from(u).fg(p.muted));
        }
        Line::from(spans)
    };
    [
        build(" Update available: ", Some(format!("  {URL}"))),
        build(" Update: ", Some(format!(" {URL}"))),
        build(" Update available: ", None),
    ]
    .into_iter()
    .find(|line| line.width() <= width)
    .unwrap_or_else(|| build(" Update ", None))
}

fn draw_chat(f: &mut Frame, app: &App, area: Rect, wide: bool, chat_focused: bool, p: &Palette) {
    // Dari daftar, Tab menuju pratinjau; chat dicapai dengan tombol chat.
    let to_chat = if app.preview.is_some() && !app.pane_focused() {
        ask_key(&app.cfg.keys)
    } else {
        "Tab".into()
    };
    let delete_key = format!("{}+Delete", app.cfg.keys.modifier);
    let word_jump_key = if cfg!(target_os = "macos") {
        "Option+←/→"
    } else {
        "Alt+←/→"
    };
    let mut hint_pairs: Vec<(&str, &str)> = if chat_focused {
        vec![
            ("Enter", "Send"),
            ("↑/↓", "Scroll"),
            (word_jump_key, "Jump word"),
            ("Esc", "Close"),
            (delete_key.as_str(), "Clear"),
        ]
    } else {
        vec![(to_chat.as_str(), "To chat"), ("Esc", "Close")]
    };
    if wide && chat_focused {
        hint_pairs.push(("Tab", "To list"));
    }
    let hints = key_hint_lines(&hint_pairs, usize::from(area.width), p.accent);
    let hints_height = u16::try_from(hints.len()).unwrap_or(1);
    let input_width = usize::from(area.width.saturating_sub(2)).max(1);
    let max_input_rows = area.height.saturating_sub(hints_height.saturating_add(10)).clamp(1, 10);
    let wrapped = (!app.chat_input.is_empty()).then(|| wrap_input(&app.chat_input, input_width, app.chat_cursor));
    let input_rows = wrapped.as_ref().map_or(1, |(lines, _, _)| {
        u16::try_from(lines.len())
            .unwrap_or(max_input_rows)
            .clamp(1, max_input_rows)
    });
    let [top, bottom, hints_area] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(input_rows + 2),
        Constraint::Length(hints_height),
    ])
    .areas(area);

    let width = usize::from(top.width.saturating_sub(2));
    let mut lines: Vec<Line<'static>> = Vec::new();
    let say = |lines: &mut Vec<Line<'static>>, text: &str, color: Color| {
        lines.extend(wrap(text, width).into_iter().map(|l| Line::from(l).fg(color)));
    };
    if app.chat.is_empty() && app.pending.is_none() {
        let intro = if app.cfg.ai.share_listing {
            "Ask anything about the highlighted item. Sent: name, folder, size, level, note, previous messages, and the names, sizes, and dates of its largest entries."
        } else {
            "Ask anything about the highlighted item. Sent: name, folder, size, level, note, and previous messages."
        };
        say(&mut lines, intro, Color::Reset);
    }
    for (idx, turn) in app.chat.iter().enumerate() {
        if idx > 0 {
            lines.push(Line::default());
        }
        push_bubble(&mut lines, BubbleKind::User(&turn.item), &turn.question, width, p);
        push_listed_note(&mut lines, app.turn_listed(idx), width, p);
        push_bubble(&mut lines, BubbleKind::Ai { error: !turn.ok }, &turn.answer, width, p);
    }
    if let Some((item, question, _)) = &app.pending {
        if !app.chat.is_empty() {
            lines.push(Line::default());
        }
        let dots = PENDING_DOTS[(app.chat_tick / 3) % PENDING_DOTS.len()];
        let waiting = format!("Claude is answering... {dots}");
        push_bubble(&mut lines, BubbleKind::User(item), question, width, p);
        push_listed_note(&mut lines, app.pending_listed(), width, p);
        push_bubble(&mut lines, BubbleKind::Ai { error: false }, &waiting, width, p);
    }
    // Di bawah riwayat supaya terlihat juga saat sudah ada percakapan.
    let blocked = match app.status {
        ai::Status::Missing => {
            Some("Claude Code is not installed. Install it first, then run claude in another terminal and log in.")
        }
        ai::Status::NotLoggedIn => Some("Not logged in. Run claude in another terminal and log in."),
        _ => None,
    };
    if let Some(why) = blocked {
        lines.push(Line::default());
        lines.extend(
            wrap(
                &format!("{why} No need to quit Sapu Jagat. Questions cannot be sent yet; press Enter to re-check."),
                width,
            )
            .into_iter()
            .map(|l| Line::from(l).fg(p.never)),
        );
    }
    let height = usize::from(top.height.saturating_sub(2));
    let max = lines.len().saturating_sub(height);
    let from_top = max - usize::from(app.chat_scroll).min(max);
    let visible: Vec<Line> = lines.into_iter().skip(from_top).take(height).collect();
    let title = app.current().map_or_else(
        || " Claude chat ".to_string(),
        |i| format!(" Claude chat: {} ", i.rule.name),
    );
    if !wide {
        f.render_widget(Clear, area);
    }
    f.render_widget(Paragraph::new(visible).block(panel_block(&title, chat_focused, p)), top);
    let input_block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if chat_focused { p.accent } else { p.muted });
    let input_inner = input_block.inner(bottom);
    let (input_lines, cursor_pos) = match wrapped {
        None => (
            vec![Line::from("Type a question...").fg(Color::Reset)],
            Position::new(input_inner.x, input_inner.y),
        ),
        Some((lines, cursor_row, cursor_col)) => {
            let visible_rows = usize::from(input_inner.height).max(1);
            let max_skip = lines.len().saturating_sub(visible_rows);
            let skip = cursor_row.saturating_add(1).saturating_sub(visible_rows).min(max_skip);
            let shown: Vec<Line> = lines
                .into_iter()
                .skip(skip)
                .take(visible_rows)
                .map(|l| Line::from(l).fg(Color::Reset))
                .collect();
            let row = u16::try_from(cursor_row.saturating_sub(skip)).unwrap_or(0);
            let col = u16::try_from(cursor_col).unwrap_or(0);
            let max_x = input_inner.right().saturating_sub(1);
            let max_y = input_inner.bottom().saturating_sub(1);
            (
                shown,
                Position::new(
                    input_inner.x.saturating_add(col).min(max_x),
                    input_inner.y.saturating_add(row).min(max_y),
                ),
            )
        }
    };
    f.render_widget(Paragraph::new(input_lines).block(input_block), bottom);
    f.render_widget(Paragraph::new(hints), hints_area);
    if chat_focused && input_inner.width > 0 && input_inner.height > 0 {
        f.set_cursor_position(cursor_pos);
    }
}

const PENDING_DOTS: [&str; 3] = ["•··", "·•·", "··•"];

enum BubbleKind<'a> {
    User(&'a str),
    Ai { error: bool },
}

fn truncate_width(text: &str, max_w: usize) -> String {
    if Line::from(text).width() <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    let limit = max_w.saturating_sub(1);
    for c in text.chars() {
        let cw = char_width(c);
        if w + cw > limit {
            break;
        }
        out.push(c);
        w += cw;
    }
    if max_w > 0 {
        out.push('…');
    }
    out
}

fn push_listed_note(lines: &mut Vec<Line<'static>>, count: usize, panel_w: usize, p: &Palette) {
    if count == 0 {
        return;
    }
    let text = truncate_width(&format!("+ list of {count} largest"), panel_w);
    let text_w = Line::from(text.as_str()).width();
    let pad = panel_w.saturating_sub(text_w);
    let style = Style::new().fg(p.muted).add_modifier(Modifier::DIM);
    let mut spans = Vec::new();
    if pad > 0 {
        spans.push(Span::raw(" ".repeat(pad)));
    }
    spans.push(Span::styled(text, style));
    lines.push(Line::from(spans));
}

fn push_bubble(lines: &mut Vec<Line<'static>>, kind: BubbleKind<'_>, text: &str, panel_w: usize, p: &Palette) {
    let cap = (panel_w * 4 / 5).min(panel_w.saturating_sub(3));
    let max_bubble_w = cap.clamp(panel_w.min(6), panel_w);
    let max_text_w = max_bubble_w.saturating_sub(4).max(1);
    let wrapped = wrap(text, max_text_w);
    let mut text_w = 0usize;
    for row in &wrapped {
        text_w = text_w.max(Line::from(row.as_str()).width());
    }
    let max_sender_w = max_bubble_w.saturating_sub(6).max(1);
    let (right, border, text_style, sender) = match kind {
        BubbleKind::User(item) => {
            let label = truncate_width(&format!("You ({item})"), max_sender_w);
            let style = Style::new().fg(Color::Reset).add_modifier(Modifier::BOLD);
            (true, p.accent, style, chip(&label, p.accent))
        }
        BubbleKind::Ai { error } => {
            let label = truncate_width("Claude", max_sender_w);
            let style = Style::new().fg(if error { p.never } else { Color::Reset });
            (false, p.muted, style, Span::from(format!(" {label} ")).fg(Color::Reset))
        }
    };
    let header_w = Line::from(sender.clone()).width();
    let min_w = (text_w + 4).max(header_w + 4);
    let bubble_w = min_w.min(max_bubble_w);
    let inner_w = bubble_w.saturating_sub(4);
    let fill = bubble_w.saturating_sub(header_w + 4);
    let margin = if right {
        " ".repeat(panel_w.saturating_sub(bubble_w))
    } else {
        String::new()
    };

    let mut top = Vec::new();
    if !margin.is_empty() {
        top.push(Span::raw(margin.clone()));
    }
    if right {
        top.push(Span::from(format!("╭{}", "─".repeat(fill + 1))).fg(border));
        top.push(sender);
        top.push(Span::from("─╮").fg(border));
    } else {
        top.push(Span::from("╭─").fg(border));
        top.push(sender);
        top.push(Span::from(format!("{}╮", "─".repeat(fill + 1))).fg(border));
    }
    lines.push(Line::from(top));

    let mut empty = Vec::new();
    if !margin.is_empty() {
        empty.push(Span::raw(margin.clone()));
    }
    empty.push(Span::from("│").fg(border));
    empty.push(Span::raw(" ".repeat(bubble_w.saturating_sub(2))));
    empty.push(Span::from("│").fg(border));
    lines.push(Line::from(empty));

    for row in wrapped {
        let row_w = Line::from(row.as_str()).width();
        let pad_r = inner_w.saturating_sub(row_w);
        let mut spans = Vec::new();
        if !margin.is_empty() {
            spans.push(Span::raw(margin.clone()));
        }
        spans.push(Span::from("│ ").fg(border));
        spans.push(Span::styled(row, text_style));
        if pad_r > 0 {
            spans.push(Span::raw(" ".repeat(pad_r)));
        }
        spans.push(Span::from(" │").fg(border));
        lines.push(Line::from(spans));
    }

    let mut bottom = Vec::new();
    if !margin.is_empty() {
        bottom.push(Span::raw(margin));
    }
    bottom.push(Span::from(format!("╰{}╯", "─".repeat(bubble_w.saturating_sub(2)))).fg(border));
    lines.push(Line::from(bottom));
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [v] = Layout::vertical([Constraint::Percentage(height)])
        .flex(Flex::Center)
        .areas(area);
    let [h] = Layout::horizontal([Constraint::Percentage(width)])
        .flex(Flex::Center)
        .areas(v);
    h
}

/// Ukuran terbesar dialog: sekitar 80% layar, atau penuh kalau layarnya sempit.
fn dialog_max(screen: Rect) -> (u16, u16) {
    let part = |size: u16, small: u16| if size < small { size } else { size / 5 * 4 };
    (part(screen.width, 60), part(screen.height, 20))
}

/// Dialog di tengah layar, mengikuti isinya sampai batas `dialog_max`.
fn dialog_area(screen: Rect, content_width: usize, rows: usize) -> Rect {
    let (max_w, max_h) = dialog_max(screen);
    let fit = |n: usize| u16::try_from(n.saturating_add(2)).unwrap_or(u16::MAX);
    let width = fit(content_width).max(40).min(max_w);
    let height = fit(rows).min(max_h);
    Rect {
        x: screen.x + (screen.width - width) / 2,
        y: screen.y + (screen.height - height) / 2,
        width,
        height,
    }
}

fn draw_report(f: &mut Frame, view: &ReportView, p: &Palette) {
    let (max_w, max_h) = dialog_max(f.area());
    let limit = usize::from(max_w.saturating_sub(2)).max(1);
    let mut body: Vec<Line> = Vec::new();
    for line in &view.lines {
        if line.is_empty() {
            body.push(Line::default());
        } else {
            body.extend(wrap(line, limit).into_iter().map(Line::from));
        }
    }
    let title = format!(" {} ", view.title);
    let mut hint = vec![Line::from(vec![
        Span::from("Press").fg(Color::Reset),
        Span::raw(" "),
        chip("any key", p.accent),
    ])];
    let scrolls = body.len() + 1 + hint.len() > usize::from(max_h.saturating_sub(2));
    if scrolls {
        hint = key_hint_lines(&[("↑/↓", "scroll"), ("other key", "close")], limit, p.accent);
        // Baris tambahan untuk penghitung posisi.
        hint.push(Line::default());
    }
    let widest = body
        .iter()
        .chain(&hint)
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .max(Line::from(title.as_str()).width());
    let area = dialog_area(f.area(), widest, body.len() + 1 + hint.len());
    f.render_widget(Clear, area);
    let frame = block(title, p);
    let inner = frame.inner(area);
    f.render_widget(frame, area);

    let [middle, _, bottom] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(u16::try_from(hint.len()).unwrap_or(1)),
    ])
    .areas(inner);
    let height = usize::from(middle.height);
    let total = body.len();
    let max = total.saturating_sub(height);
    let offset = view.scroll.get().min(max);
    view.scroll.set(offset);
    view.max_scroll.set(max);
    view.page.set(height.max(1));
    if let Some(counter) = hint.last_mut().filter(|_| scrolls) {
        let text = format!("({}-{}/{total})", offset + 1, (offset + height).min(total));
        *counter = Line::from(text).fg(p.muted);
    }
    let visible: Vec<Line> = body.into_iter().skip(offset).take(height).collect();
    f.render_widget(Paragraph::new(visible), middle);
    f.render_widget(Paragraph::new(hint), bottom);
}

fn push_tree_line(body_lines: &mut Vec<Line<'static>>, prefix: &str, cont: &str, text: &str, width: usize, fg: Color) {
    let prefix_w = prefix.chars().count();
    let inner_w = width.saturating_sub(prefix_w).max(1);
    for (idx, chunk) in wrap(text, inner_w).into_iter().enumerate() {
        let lead = if idx == 0 { prefix } else { cont };
        body_lines.push(Line::from(format!("{lead}{chunk}")).fg(fg));
    }
}

fn format_confirm_target(target: &ConfirmTarget, p: &Palette) -> (String, Color) {
    let size = human(target.bytes);
    match target.skip {
        Some(why) => (format!("{}  {size} (skipped: {why})", target.path), p.muted),
        None => (format!("{}  {size}", target.path), p.text),
    }
}

fn footer_lines(app: &App, wide_chat: bool, chat_focused: bool, width: usize, accent: Color) -> Vec<Line<'static>> {
    let k = &app.cfg.keys;
    let in_findings = app.focus == Focus::Findings;
    let show_toggle = in_findings && app.current_checkable();
    let enter_label = if in_findings { app.enter_action_label() } else { None };
    let list_rows = [
        (false, None),
        (false, Some("Close")),
        (true, None),
        (true, Some("Close")),
    ]
    .into_iter()
    .map(|(t, e)| key_hint_lines(&list_shortcuts(app, wide_chat, t, e), width, accent).len())
    .max()
    .unwrap_or(1);
    // Chat di terminal sempit menutupi panel lain: cukup petunjuk chat.
    if app.chat_open && !wide_chat {
        return key_hint_lines(&chat_footer_shortcuts(k, false), width, accent);
    }
    let pane = app.preview.is_some().then(|| {
        let mut pairs: Vec<(String, &'static str)> = vec![
            ("Tab".into(), if app.chat_open { "To chat" } else { "To list" }),
            (format!("↑/↓ ({}/{})", k.up, k.down), "Scroll"),
            ("PgUp/PgDn".into(), "Scroll"),
            ("Esc".into(), "Close preview"),
        ];
        pairs.push((format!("{}+{}", k.modifier, k.quit.to_ascii_uppercase()), "Quit"));
        key_hint_lines(&pairs, width, accent)
    });
    let chat = wide_chat.then(|| key_hint_lines(&chat_footer_shortcuts(k, true), width, accent));
    // Tinggi footer tetap saat fokus berpindah.
    let rows = [
        list_rows,
        pane.as_ref().map_or(0, Vec::len),
        chat.as_ref().map_or(0, Vec::len),
    ]
    .into_iter()
    .max()
    .unwrap_or(1);
    let shown = if app.pane_focused() {
        pane
    } else if chat_focused {
        chat
    } else {
        None
    };
    let mut lines = shown
        .unwrap_or_else(|| key_hint_lines(&list_shortcuts(app, wide_chat, show_toggle, enter_label), width, accent));
    lines.resize_with(rows.max(lines.len()), Line::default);
    lines
}

fn chat_footer_shortcuts(k: &Keys, wide: bool) -> Vec<(String, &'static str)> {
    let mut pairs = Vec::new();
    if wide {
        pairs.push(("Tab".into(), "Switch to findings"));
    }
    pairs.push(("Esc".into(), "Close chat"));
    pairs.push((format!("{}+{}", k.modifier, k.quit.to_ascii_uppercase()), "Quit"));
    pairs
}

fn ask_key(k: &Keys) -> String {
    if k.ask == '?' {
        "Shift+?".to_string()
    } else {
        k.ask.to_string()
    }
}

fn list_shortcuts(
    app: &App,
    with_chat: bool,
    show_toggle: bool,
    enter_label: Option<&'static str>,
) -> Vec<(String, &'static str)> {
    let k = &app.cfg.keys;
    let m = &k.modifier;
    let with = |c: char, text: &'static str| (format!("{m}+{}", c.to_ascii_uppercase()), text);
    let toggle = if k.toggle == ' ' {
        "Space".to_string()
    } else {
        k.toggle.to_string()
    };
    let toggle_label = if app.current_selected() { "Unselect" } else { "Select  " };
    let safe_label = if app.all_safe_selected() {
        "Unselect safe  "
    } else {
        "Select all safe"
    };
    let dry_run_label = if app.dry_run {
        "Disable dry-run"
    } else {
        "Enable dry-run "
    };
    let mut pairs = vec![
        (format!("↑/↓ ({}/{})", k.up, k.down), "Move in active panel"),
        ("←/→".into(), "Switch panel (categories/findings)"),
    ];
    if let Some(label) = enter_label {
        pairs.push(("Enter".into(), label));
    }
    if show_toggle {
        pairs.push((toggle, toggle_label));
    }
    pairs.push(with(k.select_safe, safe_label));
    pairs.push(with(k.clean, "Clean"));
    pairs.push(with(k.dry_run, dry_run_label));
    pairs.push(("Shift+←/→".into(), "Scroll names"));
    let preview = app.preview.is_some();
    if !with_chat {
        pairs.push((ask_key(k), "Chat with AI"));
    }
    let tab = if preview {
        "To preview"
    } else if with_chat {
        "Switch to chat"
    } else {
        "Categories"
    };
    pairs.push(("Tab".into(), tab));
    if with_chat {
        pairs.push(("Esc".into(), "Close chat"));
    } else if preview {
        pairs.push(("Esc".into(), "Close preview"));
    }
    pairs.push(with(k.rescan, "Rescan"));
    pairs.push(with(k.quit, "Quit"));
    pairs
}

fn chip(key: &str, accent: Color) -> Span<'static> {
    let style = match accent {
        Color::Rgb(r, g, b) => {
            let luma = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
            let fg = if luma >= 128_000 { Color::Black } else { Color::White };
            Style::new().fg(fg).bg(accent).add_modifier(Modifier::BOLD)
        }
        other => Style::new().fg(other).add_modifier(Modifier::BOLD | Modifier::REVERSED),
    };
    Span::styled(format!(" {key} "), style)
}

/// Satu tombol beserta artinya tidak pernah terpotong ke baris lain.
fn key_hint_lines<K: AsRef<str>, L: AsRef<str>>(pairs: &[(K, L)], width: usize, accent: Color) -> Vec<Line<'static>> {
    const SEP: &str = "   ";
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (key, label) in pairs {
        let pair = Line::from(vec![
            chip(key.as_ref(), accent),
            Span::raw(" "),
            Span::from(label.as_ref().to_owned()).fg(Color::Reset),
        ]);
        let pair_w = pair.width();
        match lines.last_mut() {
            Some(line) if line.width() + SEP.len() + pair_w <= width => {
                line.spans.push(Span::raw(SEP));
                line.spans.extend(pair.spans);
            }
            _ => lines.push(pair),
        }
    }
    lines
}

fn char_width(c: char) -> usize {
    let mut buf = [0u8; 4];
    let s: &str = c.encode_utf8(&mut buf);
    Line::from(s).width()
}

/// Membungkus path panjang per karakter agar setiap karakter tetap terlihat utuh.
fn wrap_chars(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for ch in text.chars() {
        let cw = char_width(ch).max(1);
        if cur_w > 0 && cur_w + cw > width {
            out.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.push(ch);
        cur_w += cw;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn wrap_input(text: &str, width: usize, cursor: usize) -> (Vec<String>, usize, usize) {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut last_w = 0usize;
    let mut char_idx = 0usize;
    let mut cursor_pos = None;
    let mut paragraphs = text.split('\n').peekable();
    while let Some(paragraph) = paragraphs.next() {
        let mut cur = String::new();
        let mut cur_w = 0usize;
        let mut rest = paragraph;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix(' ') {
                if cur_w < width {
                    if char_idx == cursor {
                        cursor_pos = Some((lines.len(), cur_w));
                    }
                    cur.push(' ');
                    cur_w += 1;
                } else if !after.is_empty() && !after.starts_with(' ') {
                    lines.push(std::mem::take(&mut cur));
                    cur_w = 0;
                    if char_idx == cursor {
                        cursor_pos = Some((lines.len(), 0));
                    }
                } else {
                    lines.push(std::mem::take(&mut cur));
                    if char_idx == cursor {
                        cursor_pos = Some((lines.len(), 0));
                    }
                    cur.push(' ');
                    cur_w = 1;
                }
                char_idx += 1;
                rest = after;
            } else {
                let split = rest.find(' ').unwrap_or(rest.len());
                let (word, after) = rest.split_at(split);
                let word_w = Line::from(word).width();
                if cur_w > 0 && cur_w + word_w > width {
                    lines.push(std::mem::take(&mut cur));
                    cur_w = 0;
                }
                if cur_w + word_w <= width {
                    for c in word.chars() {
                        if char_idx == cursor {
                            cursor_pos = Some((lines.len(), cur_w));
                        }
                        cur.push(c);
                        cur_w += char_width(c);
                        char_idx += 1;
                    }
                } else {
                    for c in word.chars() {
                        let cw = char_width(c);
                        if cur_w > 0 && cur_w + cw > width {
                            lines.push(std::mem::take(&mut cur));
                            cur_w = 0;
                        }
                        if char_idx == cursor {
                            cursor_pos = Some((lines.len(), cur_w));
                        }
                        cur.push(c);
                        cur_w += cw;
                        char_idx += 1;
                    }
                }
                rest = after;
            }
        }
        last_w = cur_w;
        if paragraphs.peek().is_some() {
            if char_idx == cursor {
                cursor_pos = Some((lines.len(), cur_w.min(width.saturating_sub(1))));
            }
            char_idx += 1;
        }
        lines.push(cur);
    }
    if last_w >= width {
        lines.push(String::new());
    }
    let (cursor_row, cursor_col) = cursor_pos.unwrap_or_else(|| {
        let row = lines.len().saturating_sub(1);
        let col = lines.last().map_or(0, |l| Line::from(l.as_str()).width());
        (row, col)
    });
    (lines, cursor_row, cursor_col)
}

/// Memecah teks per kata supaya jumlah baris bisa dihitung untuk menggulir.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for paragraph in text.lines().chain(text.is_empty().then_some("")) {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let used = line.chars().count();
            if used > 0 && used + 1 + word.chars().count() > width {
                out.push(std::mem::take(&mut line));
            } else if used > 0 {
                line.push(' ');
            }
            for c in word.chars() {
                if line.chars().count() == width {
                    out.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use std::cell::Cell;
    use std::sync::mpsc::channel;

    /// Uji lama menguji tampilan dengan pratinjau tertutup (sesudah Esc).
    fn closed_app(cfg: Config, home: std::path::PathBuf) -> App {
        let mut app = App::new(cfg, home);
        app.preview = None;
        app
    }

    #[test]
    fn wraps_words_and_long_tokens() {
        assert_eq!(wrap("satu dua tiga", 8), ["satu dua", "tiga"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 4), [""]);
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn leading_spaces(s: &str) -> usize {
        s.bytes().take_while(|&b| b == b' ').count()
    }

    fn assert_bubble_lines(lines: &[Line<'_>], sender: &str, first_text: &str, last_text: &str, border: Color) {
        assert!(
            lines.len() >= 4,
            "bubble butuh minimal 4 baris (atas, kosong, teks, bawah), dapat {}:\n{}",
            lines.len(),
            lines.iter().map(line_text).collect::<Vec<_>>().join("\n")
        );
        let top = line_text(&lines[0]);
        let empty = line_text(&lines[1]);
        let first = line_text(&lines[2]);
        let last = line_text(&lines[lines.len() - 2]);
        let bot = line_text(&lines[lines.len() - 1]);
        let margin = leading_spaces(&top);

        let top_body = &top[margin..];
        assert!(
            top_body.starts_with('╭') && top_body.ends_with('╮') && top_body.contains(sender),
            "baris atas harus memuat border dan pengirim '{sender}', dapat: {top:?}"
        );

        assert_eq!(lines[1].width(), lines[0].width(), "baris kosong harus selebar bubble");
        assert_eq!(leading_spaces(&empty), margin, "margin baris kosong harus sama");
        let empty_inner = empty[margin..]
            .strip_prefix('│')
            .and_then(|s| s.strip_suffix('│'))
            .unwrap_or_else(|| panic!("baris kosong harus dibatasi │...│, dapat: {empty:?}"));
        assert!(
            !empty_inner.is_empty() && empty_inner.chars().all(|c| c == ' '),
            "baris di bawah border atas harus kosong di dalam bubble, dapat: {empty:?}"
        );
        let left_fg = lines[1]
            .spans
            .iter()
            .find(|s| s.content.contains('│'))
            .and_then(|s| s.style.fg);
        let right_fg = lines[1]
            .spans
            .iter()
            .rev()
            .find(|s| s.content.contains('│'))
            .and_then(|s| s.style.fg);
        assert_eq!(left_fg, Some(border), "warna border kiri baris kosong harus cocok");
        assert_eq!(right_fg, Some(border), "warna border kanan baris kosong harus cocok");

        assert!(
            first.contains(first_text),
            "baris teks pertama harus tepat satu baris di bawah baris kosong ('{first_text}'), dapat: {first:?}"
        );
        assert!(
            last.contains(last_text),
            "baris teks terakhir harus tepat di atas border bawah ('{last_text}'), dapat: {last:?}"
        );

        assert_eq!(leading_spaces(&bot), margin, "margin border bawah harus sama");
        let bot_body = &bot[margin..];
        assert!(
            bot_body.starts_with('╰') && bot_body.ends_with('╯'),
            "baris bawah harus border penutup, dapat: {bot:?}"
        );
    }

    #[test]
    fn push_bubble_has_one_empty_line_between_top_border_and_text() {
        let p = palette(&Theme::default());
        let cases = [
            (BubbleKind::User("Cache1"), "Aman dihapus?", "You (Cache1)", p.accent),
            (BubbleKind::Ai { error: false }, "Ya, aman.", "Claude", p.muted),
            (BubbleKind::Ai { error: true }, "Gagal panggil AI.", "Claude", p.muted),
            (
                BubbleKind::Ai { error: false },
                "Claude is answering... •··",
                "Claude",
                p.muted,
            ),
        ];
        for (kind, text, sender, border) in cases {
            let mut lines = Vec::new();
            push_bubble(&mut lines, kind, text, 44, &p);
            assert_eq!(lines.len(), 4, "bubble satu baris untuk '{text}' harus 4 baris");
            assert_bubble_lines(&lines, sender, text, text, border);
        }

        let long = "alpha bravo charlie delta echo foxtrot golf hotel";
        for (kind, sender, border) in [
            (BubbleKind::User("Cache1"), "You (Cache1)", p.accent),
            (BubbleKind::Ai { error: false }, "Claude", p.muted),
        ] {
            let mut lines = Vec::new();
            push_bubble(&mut lines, kind, long, 32, &p);
            assert!(lines.len() > 4, "teks panjang harus terbungkus lebih dari 1 baris");
            assert_bubble_lines(&lines, sender, "alpha", "hotel", border);
        }
    }

    fn chat_test_app() -> App {
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.ai.share_listing = false;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let mut app = closed_app(cfg, std::env::temp_dir());
        app.scanning = None;
        app.cfg.ai.enabled = true;
        app.status = ai::Status::Ready;
        app.chat_open = true;
        app.mode = Mode::Ask {
            focused: Cell::new(true),
        };
        app
    }

    fn render_chat(app: &App, width: u16, height: u16) -> (Buffer, Rect) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut areas = None;
        terminal.draw(|f| areas = Some(draw(f, app))).unwrap();
        let buf = terminal.backend().buffer().clone();
        let chat = areas.unwrap().chat.expect("panel chat harus dirender");
        let lx = chat.x;
        let rx = chat.right() - 1;
        let bot_y = ((chat.y + 1)..chat.bottom())
            .find(|&y| buf[(lx, y)].symbol() == "┗" && buf[(rx, y)].symbol() == "┛")
            .expect("border bawah riwayat chat tidak ditemukan");
        let hist = Rect {
            x: lx + 1,
            y: chat.y + 1,
            width: chat.width.saturating_sub(2),
            height: bot_y - chat.y - 1,
        };
        (buf, hist)
    }

    fn rect_text(buf: &Buffer, rect: Rect) -> String {
        (rect.y..rect.bottom())
            .map(|y| (rect.x..rect.right()).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn assert_rendered_bubble(buf: &Buffer, hist: Rect, sender: &str, text: &str) -> (u16, u16) {
        let (y, x0, x1) = (hist.y..hist.bottom())
            .find_map(|y| {
                let row: String = (hist.x..hist.right()).map(|x| buf[(x, y)].symbol()).collect();
                let pos = row.find(text)?;
                let c0 = u16::try_from(row[..pos].chars().count()).unwrap();
                let c1 = c0 + u16::try_from(text.chars().count()).unwrap();
                Some((y, hist.x + c0, hist.x + c1))
            })
            .unwrap_or_else(|| panic!("teks '{text}' tidak ditemukan:\n{}", rect_text(buf, hist)));
        let lx = (hist.x..x0)
            .rev()
            .find(|&x| buf[(x, y)].symbol() == "│")
            .unwrap_or_else(|| panic!("border kiri bubble '{text}' tidak ditemukan:\n{}", rect_text(buf, hist)));
        let rx = (x1..hist.right())
            .find(|&x| buf[(x, y)].symbol() == "│")
            .unwrap_or_else(|| {
                panic!(
                    "border kanan bubble '{text}' tidak ditemukan:\n{}",
                    rect_text(buf, hist)
                )
            });
        assert!(
            y >= hist.y + 2,
            "harus ada border atas dan satu baris kosong di atas '{text}':\n{}",
            rect_text(buf, hist)
        );
        let top_y = y - 2;
        let empty_y = y - 1;
        let bot_y = y + 1;
        assert!(bot_y < hist.bottom(), "border bawah bubble '{text}' terpotong");

        let top_row: String = (lx..=rx).map(|x| buf[(x, top_y)].symbol()).collect();
        assert!(
            buf[(lx, top_y)].symbol() == "╭" && buf[(rx, top_y)].symbol() == "╮" && top_row.contains(sender),
            "border atas bubble harus memuat '{sender}', dapat: {top_row:?}\n{}",
            rect_text(buf, hist)
        );
        assert_eq!(buf[(lx, empty_y)].symbol(), "│", "border kiri baris kosong hilang");
        assert_eq!(buf[(rx, empty_y)].symbol(), "│", "border kanan baris kosong hilang");
        assert_eq!(buf[(lx, empty_y)].style().fg, buf[(lx, top_y)].style().fg);
        assert_eq!(buf[(rx, empty_y)].style().fg, buf[(rx, top_y)].style().fg);
        assert!(
            ((lx + 1)..rx).all(|x| buf[(x, empty_y)].symbol() == " "),
            "baris antara border atas dan '{text}' harus kosong:\n{}",
            rect_text(buf, hist)
        );
        assert!(
            buf[(lx, bot_y)].symbol() == "╰" && buf[(rx, bot_y)].symbol() == "╯",
            "border bawah bubble harus tepat di bawah '{text}':\n{}",
            rect_text(buf, hist)
        );
        (top_y, bot_y)
    }

    #[test]
    fn draw_chat_bubbles_have_empty_line_for_user_answer_error_and_loading() {
        for width in [120u16, 80] {
            let mut app = chat_test_app();
            app.chat = vec![
                ai::Turn {
                    item: "Cache1".into(),
                    question: "Aman dihapus?".into(),
                    answer: "Ya, aman.".into(),
                    ok: true,
                },
                ai::Turn {
                    item: "Cache2".into(),
                    question: "Cek lagi?".into(),
                    answer: "Gagal panggil AI.".into(),
                    ok: false,
                },
            ];
            let (buf, hist) = render_chat(&app, width, 40);
            assert_rendered_bubble(&buf, hist, "You (Cache1)", "Aman dihapus?");
            assert_rendered_bubble(&buf, hist, "Claude", "Ya, aman.");
            assert_rendered_bubble(&buf, hist, "You (Cache2)", "Cek lagi?");
            assert_rendered_bubble(&buf, hist, "Claude", "Gagal panggil AI.");

            app.chat.clear();
            let (_tx, rx) = channel::<Result<String, String>>();
            app.pending = Some(("Cache3".into(), "Menunggu?".into(), rx));
            let (buf_p, hist_p) = render_chat(&app, width, 40);
            assert_rendered_bubble(&buf_p, hist_p, "You (Cache3)", "Menunggu?");
            assert_rendered_bubble(&buf_p, hist_p, "Claude", "Claude is answering...");
        }
    }

    #[test]
    fn draw_chat_scroll_shows_full_newest_at_bottom_and_reaches_oldest_at_top() {
        let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for width in [120u16, 80] {
            let mut app = chat_test_app();
            app.chat = (0..10)
                .map(|i| ai::Turn {
                    item: format!("Item{i:02}"),
                    question: format!("Tanya-{i:02}"),
                    answer: format!("Jawab-{i:02}"),
                    ok: true,
                })
                .collect();

            let (buf0, hist0) = render_chat(&app, width, 24);
            let (_, bot_y) = assert_rendered_bubble(&buf0, hist0, "Claude", "Jawab-09");
            assert_eq!(
                bot_y,
                hist0.bottom() - 1,
                "pesan terbaru harus terlihat penuh sampai border bawah (width={width})"
            );
            assert!(!rect_text(&buf0, hist0).contains("Tanya-00"));

            for _ in 0..150 {
                app.on_key(press(KeyCode::Up));
            }
            let (buf_top, hist_top) = render_chat(&app, width, 24);
            let (top_y, _) = assert_rendered_bubble(&buf_top, hist_top, "You (Item00)", "Tanya-00");
            assert_eq!(
                top_y, hist_top.y,
                "gulir ke atas harus menampilkan pesan terlama penuh dari border atas (width={width})"
            );
            assert!(!rect_text(&buf_top, hist_top).contains("Jawab-09"));

            for _ in 0..150 {
                app.on_key(press(KeyCode::Down));
            }
            let (buf_bot, hist_bot) = render_chat(&app, width, 24);
            let (_, bot_y2) = assert_rendered_bubble(&buf_bot, hist_bot, "Claude", "Jawab-09");
            assert_eq!(bot_y2, hist_bot.bottom() - 1);
            assert!(!rect_text(&buf_bot, hist_bot).contains("Tanya-00"));

            let (_tx, rx) = channel::<Result<String, String>>();
            app.pending = Some(("Item10".into(), "Tanya-10".into(), rx));
            let (buf_pend, hist_pend) = render_chat(&app, width, 24);
            let (_, pend_bot) = assert_rendered_bubble(&buf_pend, hist_pend, "Claude", "Claude is answering...");
            assert_eq!(pend_bot, hist_pend.bottom() - 1);
        }
    }

    fn header_test_app() -> App {
        let mut cfg = Config::default();
        cfg.ai.enabled = false;
        cfg.rules.disable = crate::rules::builtin().into_iter().map(|r| r.id).collect();
        let mut app = closed_app(cfg, std::env::temp_dir());
        app.scanning = None;
        app.disk = None;
        app
    }

    fn make_level_item(id: &str, category: &str, name: &str, level: Level, bytes: u64) -> crate::scan::Item {
        let root = std::env::temp_dir().join(id);
        crate::scan::Item {
            rule: crate::rules::Rule {
                id: id.into(),
                category: category.into(),
                name: name.into(),
                path: id.into(),
                level,
                note: format!("Note for {name}"),
                busy: None,
            },
            roots: vec![root.clone()],
            targets: vec![root.join("entry")],
            bytes,
            unreadable: false,
        }
    }

    fn render_ui(app: &App, width: u16, height: u16) -> (Buffer, Areas) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut areas = None;
        terminal.draw(|f| areas = Some(draw(f, app))).unwrap();
        (terminal.backend().buffer().clone(), areas.unwrap())
    }

    fn buf_row(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    fn find_row_segment(buf: &Buffer, y: u16, needle: &str) -> Option<u16> {
        let chars: Vec<char> = needle.chars().collect();
        'col: for x0 in 0..buf.area.width {
            if usize::from(x0) + chars.len() > usize::from(buf.area.width) {
                break;
            }
            for (i, ch) in chars.iter().enumerate() {
                let mut enc = [0u8; 4];
                let expected: &str = ch.encode_utf8(&mut enc);
                let x = x0 + u16::try_from(i).unwrap();
                if buf[(x, y)].symbol() != expected {
                    continue 'col;
                }
            }
            return Some(x0);
        }
        None
    }

    fn settle_disk_unavailable(app: &mut App) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while app.disk_loading() && std::time::Instant::now() < deadline {
            app.tick();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!app.disk_loading(), "disk reader should finish");
        app.disk = None;
    }

    fn assert_level_counts_colored(
        buf: &Buffer,
        header_height: u16,
        safe: usize,
        keep: usize,
        review: usize,
        p: &Palette,
        ctx: &str,
    ) {
        assert!(
            header_height >= 2,
            "{ctx}: header must have at least 2 rows, got {header_height}"
        );
        let expected = format!("SAFE {safe}  KEEP {keep}  REVIEW {review}");
        let header_text = (0..header_height)
            .map(|y| buf_row(buf, y))
            .collect::<Vec<_>>()
            .join("\n");
        let row0 = buf_row(buf, 0);
        assert!(
            !row0.contains("SAFE ") && !row0.contains("KEEP ") && !row0.contains("REVIEW "),
            "{ctx}: header row 1 must not show level counts:\n{header_text}"
        );
        let y = 1u16;
        let x0 = find_row_segment(buf, y, &expected).unwrap_or_else(|| {
            panic!("{ctx}: header row 2 must contain {expected:?} in order:\n{header_text}");
        });
        assert!(
            !header_text.contains("MANUAL"),
            "{ctx}: header must not count or show MANUAL:\n{header_text}"
        );
        let parts = [
            (format!("SAFE {safe}"), p.safe),
            (format!("KEEP {keep}"), p.never),
            (format!("REVIEW {review}"), p.check),
        ];
        let mut cursor = x0;
        for (idx, (part, color)) in parts.iter().enumerate() {
            for ch in part.chars() {
                if ch != ' ' {
                    assert_eq!(
                        buf[(cursor, y)].style().fg,
                        Some(*color),
                        "{ctx}: char '{ch}' in {part:?} at ({cursor}, {y}) must use list level color {color:?}"
                    );
                }
                cursor += 1;
            }
            if idx + 1 < parts.len() {
                cursor += 2;
            }
        }
    }

    #[test]
    fn header_stays_two_rows_when_update_available_is_none() {
        let mut app = header_test_app();
        app.update_available = None;
        for width in [80u16, 100, 140] {
            let (buf, areas) = render_ui(&app, width, 30);
            assert_eq!(
                areas.sidebar.y, 2,
                "width={width}: header must stay 2 rows when update_available is None"
            );
            assert_eq!(areas.list.y, 2);
            let header_text = (0..2).map(|y| buf_row(&buf, y)).collect::<Vec<_>>().join("\n");
            assert!(
                !header_text.to_lowercase().contains("update"),
                "width={width}: header must not show update notice when None:\n{header_text}"
            );
        }
    }

    #[test]
    fn header_adds_third_row_when_update_available_across_widths() {
        let mut app = header_test_app();
        app.update_available = Some("0.1.3".into());
        for width in [50u16, 80, 100, 140] {
            let (buf, areas) = render_ui(&app, width, 30);
            assert_eq!(
                areas.sidebar.y, 3,
                "width={width}: header must expand to 3 rows when update_available is Some"
            );
            assert_eq!(areas.list.y, 3);
            let row2 = buf_row(&buf, 2);
            assert!(
                row2.contains("v0.1.3"),
                "width={width}: update header row must always show 'v0.1.3', got: {row2:?}"
            );
            assert!(
                row2.to_lowercase().contains("update"),
                "width={width}: update header row must mention update, got: {row2:?}"
            );
            if width >= 80 {
                assert!(
                    row2.contains("github.com/yumtaufikhidayat/sapujagat/releases/latest"),
                    "width={width}: update header row must include release URL, got: {row2:?}"
                );
            }
        }
    }

    #[test]
    fn header_shows_colored_level_counts_across_widths_states_and_themes() {
        #[derive(Clone, Copy, Debug)]
        enum DiskState {
            Loaded,
            Loading,
            Unavailable,
        }

        let gib = 1024u64 * 1024 * 1024;
        let make_items = || {
            vec![
                make_level_item("s1", "Android", "Safe One", Level::Aman, 2 * gib),
                make_level_item("s2", "Packages", "Safe Two", Level::Aman, gib),
                make_level_item("k1", "System", "Keep One", Level::Jangan, 3 * gib),
                make_level_item("r1", "Android", "Review One", Level::Cek, gib),
                make_level_item("r2", "System", "Review Two", Level::Cek, gib),
                make_level_item("r3", "Packages", "Review Three", Level::Cek, gib),
                make_level_item("m1", "System", "Manual One", Level::Manual, gib),
            ]
        };

        for preset in ["catppuccin-mocha", "gruvbox", "terminal"] {
            let mut loading_app = header_test_app();
            loading_app.cfg.theme.preset = preset.into();
            loading_app.items = make_items();

            let mut unavailable_app = header_test_app();
            settle_disk_unavailable(&mut unavailable_app);
            unavailable_app.cfg.theme.preset = preset.into();
            unavailable_app.items = make_items();

            let p = palette(&loading_app.cfg.theme);

            for width in [80u16, 100, 140] {
                for (dry_run, scanning, disk_state) in [
                    (true, false, DiskState::Loaded),
                    (false, true, DiskState::Loaded),
                    (false, true, DiskState::Loading),
                    (false, true, DiskState::Unavailable),
                ] {
                    let app = match disk_state {
                        DiskState::Unavailable => &mut unavailable_app,
                        DiskState::Loaded | DiskState::Loading => &mut loading_app,
                    };
                    app.dry_run = dry_run;
                    app.disk = matches!(disk_state, DiskState::Loaded).then_some(crate::disk::Disk {
                        total: 460 * gib,
                        free: 147 * gib,
                    });
                    let _tx = if scanning {
                        let (tx, rx) = channel();
                        app.scanning = Some(rx);
                        Some(tx)
                    } else {
                        app.scanning = None;
                        None
                    };
                    app.cfg.ai.enabled = true;
                    app.status = ai::Status::Missing;

                    let (buf, areas) = render_ui(app, width, 30);
                    let header_h = areas.sidebar.y;
                    let row0 = buf_row(&buf, 0);
                    let row1 = buf_row(&buf, 1);
                    let header_text = (0..header_h).map(|y| buf_row(&buf, y)).collect::<Vec<_>>().join("\n");
                    let ctx = format!(
                        "preset={preset} width={width} dry_run={dry_run} scanning={scanning} disk={disk_state:?}"
                    );

                    assert_level_counts_colored(&buf, header_h, 2, 1, 3, &p, &ctx);

                    let mode_label = if dry_run { "DRY-RUN" } else { "LIVE RUN" };
                    assert!(
                        row0.contains(mode_label),
                        "{ctx}: header row 1 must show {mode_label:?}:\n{header_text}"
                    );
                    if scanning {
                        assert!(
                            row0.contains("scanning..."),
                            "{ctx}: header row 1 must show 'scanning...':\n{header_text}"
                        );
                    }
                    match disk_state {
                        DiskState::Loaded => {
                            assert!(
                                row1.contains("disk") && row1.contains("68%"),
                                "{ctx}: header row 2 must still show disk info:\n{header_text}"
                            );
                        }
                        DiskState::Loading => {
                            assert!(
                                row1.contains(" disk: loading..."),
                                "{ctx}: header row 2 must show ' disk: loading...':\n{header_text}"
                            );
                        }
                        DiskState::Unavailable => {
                            assert!(
                                row1.contains(" disk: unavailable"),
                                "{ctx}: header row 2 must show ' disk: unavailable':\n{header_text}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn header_level_counts_ignore_category_filter_and_manual_items() {
        let mib = 1024u64 * 1024;
        let mut app = header_test_app();
        app.items = vec![
            make_level_item("s1", "Android", "Safe Android", Level::Aman, 10 * mib),
            make_level_item("s2", "Packages", "Safe Packages", Level::Aman, 20 * mib),
            make_level_item("k1", "Packages", "Keep Packages", Level::Jangan, 30 * mib),
            make_level_item("r1", "Android", "Review Android", Level::Cek, 40 * mib),
            make_level_item("r2", "System", "Review System 1", Level::Cek, 50 * mib),
            make_level_item("r3", "System", "Review System 2", Level::Cek, 60 * mib),
            make_level_item("m1", "System", "Manual System", Level::Manual, 70 * mib),
        ];
        let p = palette(&app.cfg.theme);
        let cats = app.categories();
        assert!(cats.len() >= 4, "expected All plus Android, Packages, System: {cats:?}");

        for (idx, cat_name) in cats.iter().enumerate() {
            app.set_category(idx);
            for width in [80u16, 100, 140] {
                let (buf, areas) = render_ui(&app, width, 30);
                let ctx = format!("category={cat_name} width={width}");
                assert_level_counts_colored(&buf, areas.sidebar.y, 2, 1, 3, &p, &ctx);
            }
        }

        // Only MANUAL items (and empty): counts must be all zeroes.
        app.items = vec![make_level_item("m1", "System", "Manual Only", Level::Manual, 10 * mib)];
        app.set_category(0);
        let (buf_manual, areas_manual) = render_ui(&app, 80, 30);
        assert_level_counts_colored(&buf_manual, areas_manual.sidebar.y, 0, 0, 0, &p, "manual only");

        app.items.clear();
        let (buf_empty, areas_empty) = render_ui(&app, 80, 30);
        assert_level_counts_colored(&buf_empty, areas_empty.sidebar.y, 0, 0, 0, &p, "empty");
    }
}
