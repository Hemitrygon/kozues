//! 画面を描く。

use std::time::SystemTime;

use chrono::{DateTime, Local};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Focus, INDENT};
use crate::icons::IconSet;
use crate::app::ListKind;
use crate::keymap::{FOOTER_BOOKMARKS, FOOTER_CONFIRM, FOOTER_DEVICES, FOOTER_FILTER, FOOTER_NETWORK, FOOTER_INFO, FOOTER_OPEN, FOOTER_PROMPT, FOOTER_SEARCH, FOOTER_TRASH, HELP_GROUPS};
use crate::loader::NO_PERMISSION;
use crate::sysinfo;
use crate::preview::Preview;
use crate::prompt::Lang;
use crate::tree::{Children, Kind, Node, RowKind};

/// 配色。
mod pal {
    use ratatui::style::Color;
    pub const ACCENT: Color = Color::Rgb(122, 162, 247);
    pub const DIR: Color = Color::Rgb(122, 162, 247);
    pub const FILE: Color = Color::Rgb(192, 198, 216);
    pub const EXEC: Color = Color::Rgb(158, 206, 106);
    pub const LINK: Color = Color::Rgb(125, 207, 255);
    pub const META: Color = Color::Rgb(100, 107, 136);
    pub const DIM: Color = Color::Rgb(86, 92, 118);
    pub const ERROR: Color = Color::Rgb(247, 118, 142);
    pub const WARN: Color = Color::Rgb(224, 175, 104);
    /// 選んだ行（濃いめの青の帯に、白い字）。
    pub const SEL_BG: Color = Color::Rgb(44, 82, 176);
    pub const SEL_FILE: Color = Color::Rgb(255, 255, 255);
    pub const SEL_DIR: Color = Color::Rgb(255, 255, 255);
    pub const SEL_META: Color = Color::Rgb(196, 210, 245);
    pub const SEL_BRANCH: Color = Color::Rgb(150, 182, 250);
    /// プレビューの見出しの帯。
    pub const HEAD_BG: Color = Color::Rgb(58, 66, 98);
    /// 分割ビューの、操作していない区画のカーソルの行。
    pub const GHOST_BG: Color = Color::Rgb(40, 44, 60);
    /// タブ（選択の青と分けて、琥珀色）。
    pub const TAB: Color = Color::Rgb(240, 196, 120);
    /// 絞り込み・検索で一致した文字。
    pub const HIT: Color = Color::Rgb(255, 184, 108);
    /// 枝。深さごとに少しずつ色を変える（くすんだ色だけ）。
    pub const BRANCH: [Color; 4] = [
        Color::Rgb(78, 88, 124),
        Color::Rgb(70, 106, 112),
        Color::Rgb(104, 86, 122),
        Color::Rgb(112, 100, 78),
    ];
    /// 薄める先（暗い背景のつもり）。
    pub const BG: (u8, u8, u8) = (30, 32, 42);
    pub const BAR_BG: Color = Color::Rgb(30, 32, 44);
    pub const BADGE_FG: Color = Color::Rgb(20, 22, 32);
    /// このソフトのメモリと CPU（上の帯の右端）。
    pub const USAGE: Color = Color::Rgb(187, 154, 247);
    /// キーの一覧の説明（読みやすいよう、META より明るく）。
    pub const HELP_TEXT: Color = Color::Rgb(169, 177, 214);
}

const SIZE_W: usize = 9;
/// 今いるフォルダの外の行を、どれだけ暗くするか（0〜1）。
const DIM_ROW: f32 = 0.55;
/// 日時の欄（「26-12-01 02:54」）。
const DATE_W: usize = 14;
/// 権限の欄（「755」「1777」）。
const PERM_W: usize = 4;

pub fn draw(frame: &mut Frame, app: &mut App) {
    // 下に並べるキーの一覧（そのときに使えるもの）。幅に合わせて折り返す。
    let items = if app.confirm.is_some() {
        FOOTER_CONFIRM
    } else if let Some(l) = &app.list {
        match l.kind {
            ListKind::Trash(_) => FOOTER_TRASH,
            ListKind::Bookmarks => FOOTER_BOOKMARKS,
            ListKind::Info => FOOTER_INFO,
            ListKind::Devices(_) => FOOTER_DEVICES,
            ListKind::Network(_) => FOOTER_NETWORK,
            ListKind::Open(..) => FOOTER_OPEN,
        }
    } else if app.name_input.is_some() {
        FOOTER_PROMPT
    } else if app.search.is_some() {
        FOOTER_SEARCH
    } else if app.filter.is_some() {
        FOOTER_FILTER
    } else {
        &[]
    };
    let width = frame.area().width as usize;
    let keys = match (app.show_keys, items.is_empty()) {
        (false, _) => Vec::new(),
        // ふだんは、分類ごとの表。
        (true, true) => help_grid(HELP_GROUPS, width, app.admin),
        (true, false) => key_lines(items, width),
    };
    // タブが 2 つ以上のときだけ、上にタブの行（名前と下の線）を出す。
    let tabs_on = app.tab_labels().len() >= 2;
    let tab_h = if tabs_on { 1 } else { 0 };
    let [top, rule, header, _, body, _, footer, keys_area] = Layout::vertical([
        Constraint::Length(tab_h),
        Constraint::Length(tab_h),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(keys.len() as u16),
    ])
    .areas(frame.area());
    frame.render_widget(Paragraph::new(keys), keys_area);

    // プレビューを出すときは、右側に欄を分ける。
    let (tree_area, preview_area) = if app.preview_on && body.width >= 60 {
        let [t, p] = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(body);
        (t, Some(p))
    } else {
        (body, None)
    };

    let focus = app.focus();
    // 右の欄（サイズ・日時）を除いた、名前を置ける幅でずらし始める位置を決める。
    let w = tree_area.width as usize;
    let right_w = if w >= 44 { SIZE_W } else { 0 } + if w >= 70 { 2 + PERM_W + 2 + DATE_W } else { 0 } + 2;
    app.set_slide_target(w.saturating_sub(right_w));
    app.step_slide();

    draw_header(frame, app, &focus, header, !tabs_on);
    // 分割しているときは、ツリーの欄を上下に分ける（間に 1 行の区切り）。
    let (main_area, other_area, sep_area) = if app.other.is_some() && tree_area.height >= 7 {
        let [a, sep, b] = Layout::vertical([Constraint::Percentage(50), Constraint::Length(1), Constraint::Min(1)]).areas(tree_area);
        if app.active_top { (a, Some(b), Some(sep)) } else { (b, Some(a), Some(sep)) }
    } else {
        (tree_area, None, None)
    };
    draw_tree(frame, app, &focus, main_area);
    if let (Some(area), Some(sep)) = (other_area, sep_area) {
        // 区切りの線。左端の印で、操作中の区画（上か下か）を示す。
        let w = sep.width as usize;
        let mark = if app.active_top { " ▲ " } else { " ▼ " };
        let line = Line::from(vec![
            Span::styled(mark, Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled("─".repeat(w.saturating_sub(3)), Style::new().fg(pal::BRANCH[0])),
        ]);
        frame.render_widget(Paragraph::new(line), sep);
        // 控えの区画を、一時的に入れ替えて描く（横すべりは動かさず、目指す位置にそろえる）。
        app.swap_pane();
        app.drawing_inactive = true;
        let f2 = app.focus();
        app.set_slide_target(w.saturating_sub(right_w));
        app.snap_slide();
        draw_tree(frame, app, &f2, area);
        app.drawing_inactive = false;
        app.swap_pane();
    }
    if let Some(p) = preview_area {
        app.preview_height = p.height as usize;
        draw_preview(frame, app, p);
    }
    draw_footer(frame, app, footer);
    if app.search.is_some() {
        draw_search(frame, app, body);
    }
    if app.list.is_some() {
        draw_list(frame, app, body);
    }
    if tabs_on {
        draw_top(frame, app, top, rule);
    }
}

// ── 上の帯（starship 風）──────────────────────────

fn draw_header(frame: &mut Frame, app: &App, focus: &Focus, area: Rect, with_brand: bool) {
    let width = area.width as usize;
    // タブがあるときは、名前の帯はタブの行に出すので、ここには出さない。
    let mut spans: Vec<Span<'static>> = if with_brand { vec![brand(), Span::raw(" ")] } else { vec![Span::raw(" ")] };
    if app.admin {
        spans.push(Span::styled(" root 権限 ", Style::new().bg(pal::ERROR).fg(pal::BADGE_FG).add_modifier(Modifier::BOLD)));
        spans.push(Span::raw(" "));
    }

    // 場所。画面から消えた階層は暗く、見えている階層は starship と同じ太字の水色。
    if let Some(dir) = app.selected_dir() {
        let home = app.home.to_string_lossy().into_owned();
        let dir_path = app.tree.get(dir).path.to_string_lossy().into_owned();
        // 名前の始まりが左端より左へ出た祖先のうち、いちばん深いもの。
        let hidden_levels = app.shift_target_levels();
        let head = hidden_levels
            .checked_sub(1)
            .and_then(|d| focus.ancestors.get(d))
            .map(|&r| {
                let p = app.tree.get(app.rows[r].kind.node()).path.to_string_lossy().into_owned();
                pretty_path(&p, &home)
            })
            .unwrap_or_default();
        let full = pretty_path(&dir_path, &home);
        // 左へ消えた祖先の階層までを暗くする。
        // head が full の頭と同じ形のときだけ分ける（「/」や、~ に置き換えた形の違いで、文字の途中で切らない）。
        let hidden_len = hidden_prefix_len(&full, &head);
        let (hidden, shown) = full.split_at(hidden_len);
        let cyan = Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD);
        if !hidden.is_empty() {
            spans.push(Span::styled(hidden.to_string(), Style::new().fg(pal::DIM)));
        }
        spans.push(Span::styled(shown.to_string(), cyan));
        spans.push(Span::raw(" "));
    }

    if let Some(ctx) = app.context() {
        let plain = Style::new();
        if let Some(git) = &ctx.git {
            spans.push(Span::styled("on ", plain));
            spans.push(Span::styled(
                format!("\u{e0a0} {}", git.branch),
                Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(" "));
            if !git.status.is_empty() {
                spans.push(Span::styled(
                    format!("[{}]", git.status),
                    Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::raw(" "));
            }
        }
        if let Some(v) = &ctx.package {
            spans.push(Span::styled("is ", plain));
            spans.push(Span::styled(
                format!("📦 {v}"),
                Style::new().fg(Color::Indexed(208)).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(" "));
        }
        for (i, t) in ctx.toolchains.iter().enumerate() {
            let (sym, color) = match t.lang {
                Lang::Rust => ("🦀", Color::Red),
                Lang::Node => ("\u{e718}", Color::Green),
                Lang::Python => ("🐍", Color::Yellow),
                Lang::Go => ("🐹", Color::Cyan),
            };
            if i == 0 {
                spans.push(Span::styled("via ", plain));
            }
            spans.push(Span::styled(
                format!("{sym} {}", t.version),
                Style::new().fg(color).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(" "));
        }
    }

    // 右端に並び方（入るときだけ）。
    let mut right = app.sort.describe().to_string();
    if app.sort.dirs_first {
        right.push_str(" · フォルダが先");
    }
    if app.show_hidden {
        right.push_str(" · 隠しファイル表示");
    }
    right.push(' ');
    // その右に、このソフトのメモリと CPU。幅が足りなければ、並び方を先に外す。
    let usage = if app.show_usage {
        format!("│ メモリ {}  CPU {:.1}% ", human_size(app.usage.rss), app.usage.cpu)
    } else {
        String::new()
    };
    let used = spans_width(&spans);
    let meta = Style::new().fg(pal::META);
    if used + right.width() + usage.width() + 2 <= width {
        spans.push(Span::raw(" ".repeat(width - used - right.width() - usage.width())));
        spans.push(Span::styled(right, meta));
        spans.push(Span::styled(usage, Style::new().fg(pal::USAGE)));
    } else if !usage.is_empty() && used + usage.width() + 2 <= width {
        spans.push(Span::raw(" ".repeat(width - used - usage.width())));
        spans.push(Span::styled(usage, Style::new().fg(pal::USAGE)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

// ── ツリー ─────────────────────────────────────

fn draw_tree(frame: &mut Frame, app: &mut App, focus: &Focus, area: Rect) {
    let height = area.height as usize;
    app.scroll_into_view(focus, height);
    let width = area.width as usize;
    let show_date = width >= 70;
    let show_size = width >= 44;
    let shift = app.shift.round().max(0.0) as usize;

    let cur = app.cursor;
    // 今いるフォルダの中（親の行の下）の範囲。ここと祖先の行は、ふつうの明るさ。
    let inside = match focus.ancestors.last() {
        Some(&p) => {
            let pd = app.rows[p].depth;
            let mut e = p + 1;
            while e < app.rows.len() && app.rows[e].depth > pd {
                e += 1;
            }
            (p + 1, e)
        }
        None => (0, app.rows.len()),
    };
    let lines: Vec<Line> = focus
        .visible
        .iter()
        .skip(app.offset)
        .take(height)
        .map(|&r| {
            let dimmed = r != cur && !(r >= inside.0 && r < inside.1) && !focus.ancestors.contains(&r);
            // 選択・切り取りの数は、今いる階層の行にだけ出す。
            let level = r >= inside.0 && r < inside.1 && app.rows[r].depth == app.rows[cur].depth;
            // 控えの区画では、カーソルの行を目立たない帯にするだけ。
            let ghost = r == cur && app.drawing_inactive;
            let mut line = render_row(app, r, r == cur && !ghost, dimmed, level, width, shift, show_size, show_date);
            if ghost {
                let used = spans_width(&line.spans);
                if used < width {
                    line.spans.push(Span::raw(" ".repeat(width - used)));
                }
                line = line.style(Style::new().bg(pal::GHOST_BG));
            }
            line
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

#[allow(clippy::too_many_arguments)]
fn render_row(
    app: &App,
    r: usize,
    selected: bool,
    dimmed: bool,
    level: bool,
    width: usize,
    shift: usize,
    show_size: bool,
    show_date: bool,
) -> Line<'static> {
    let row = &app.rows[r];
    let node = app.tree.get(row.kind.node());
    // 暗くする行は、名前・印・右の欄だけを暗くする（枝の色は変えない）。
    let tint = |st: Style| if dimmed { fade_style(st, DIM_ROW) } else { st };
    let marked = matches!(row.kind, RowKind::Node(_)) && app.is_marked(&node.path);

    // 枝の部分（あとで左を削る）。
    let mut tree_spans: Vec<Span<'static>> = Vec::new();
    // 枝の色は深さだけで決める（選んだ行の上では明るい青）。
    let branch_style = |c: usize| {
        if selected {
            Style::new().fg(pal::SEL_BRANCH)
        } else {
            Style::new().fg(pal::BRANCH[c % pal::BRANCH.len()])
        }
    };
    let depth = row.depth;
    for c in 0..depth.saturating_sub(1) {
        let ancestor_last = Node::guide_last(row.guides, c);
        let s = if ancestor_last { " ".repeat(INDENT) } else { format!("│{}", " ".repeat(INDENT - 1)) };
        tree_spans.push(Span::styled(s, branch_style(c)));
    }

    let mut name_spans: Vec<Span<'static>> = Vec::new();
    let mut right = String::new();
    match row.kind {
        RowKind::Node(_) => {
            let is_dir = node.is_dir_like();
            let marker = match (is_dir, node.expanded) {
                (true, true) => "▾ ",
                (true, false) => "▸ ",
                _ => "─ ",
            };
            if depth > 0 {
                let conn = format!("{}{}", if row.is_last { "╰" } else { "├" }, "─".repeat(INDENT - 3));
                let bs = branch_style(depth - 1);
                tree_spans.push(Span::styled(conn, bs));
                let ms = if is_dir && !selected { tint(Style::new().fg(pal::ACCENT)) } else { bs };
                tree_spans.push(Span::styled(marker, ms));
            } else {
                let c = if selected { pal::SEL_BRANCH } else { pal::ACCENT };
                tree_spans.push(Span::styled("▾ ", Style::new().fg(c)));
            }

            let mut style = tint(name_style(node, selected));
            if marked {
                style = style.fg(if selected { pal::SEL_FILE } else { pal::HIT }).add_modifier(Modifier::BOLD);
            }
            if app.is_cut(&node.path) {
                // 切り取り中は斜体で暗く。
                style = fade_style(style, 0.45).add_modifier(Modifier::ITALIC);
            }
            let icon = app.icons.icon(node);
            if !icon.is_empty() {
                name_spans.push(Span::styled(icon, style));
            }
            let mut name = if depth == 0 {
                pretty_path(&node.path.to_string_lossy(), &app.home.to_string_lossy())
            } else {
                node.name.clone()
            };
            if is_dir && app.icons == IconSet::Plain && depth > 0 {
                name.push('/');
            }
            // 絞り込み中は、一致した文字に色を付ける。
            let hits = app.filter.as_ref().and_then(|f| f.indices.get(&row.kind.node()));
            match hits {
                Some(idx) => name_spans.extend(highlight_spans(&name, idx, style)),
                None => name_spans.push(Span::styled(name, style)),
            }
            if let Kind::Symlink { .. } = node.kind
                && let Ok(target) = std::fs::read_link(&node.path) {
                    name_spans.push(Span::styled(
                        format!(" → {}", target.to_string_lossy()),
                        Style::new().fg(pal::META).add_modifier(Modifier::ITALIC),
                    ));
                }
            if show_size {
                right.push_str(&pad_left(&size_text(node), SIZE_W));
            }
            if show_date {
                // 項目の右に権限（755 など）、その右に日時。
                right.push_str("  ");
                right.push_str(&pad_left(&format!("{:o}", node.mode & 0o7777), PERM_W));
                right.push_str("  ");
                right.push_str(&pad_left(&date_text(node.modified), DATE_W));
            }
            right.push_str("  ");
        }
        RowKind::Loading(_) | RowKind::Empty(_) | RowKind::Error(_) => {
            let bs = branch_style(depth - 1);
            tree_spans.push(Span::styled(format!("╰{}  ", "─".repeat(INDENT - 3)), bs));
            let (text, style) = match row.kind {
                RowKind::Loading(_) => ("読み込み中…".to_string(), Style::new().fg(pal::DIM).add_modifier(Modifier::ITALIC)),
                RowKind::Empty(_) => ("（空）".to_string(), Style::new().fg(pal::DIM).add_modifier(Modifier::ITALIC)),
                _ => {
                    let msg = match &node.children {
                        Children::Error(m) => m.clone(),
                        _ => String::new(),
                    };
                    if msg == NO_PERMISSION && !app.admin {
                        (format!("⚠ {msg}（R: root 権限で開く）"), Style::new().fg(pal::ERROR))
                    } else {
                        (format!("⚠ 読み込めません: {msg}"), Style::new().fg(pal::ERROR))
                    }
                }
            };
            name_spans.push(Span::styled(text, style));
        }
    }

    // 左端：選んだ行の印と余白。
    // 左端：印。
    let mut spans: Vec<Span<'static>> = vec![if marked {
        Span::styled("● ", Style::new().fg(pal::HIT).add_modifier(Modifier::BOLD))
    } else {
        Span::raw("  ")
    }];
    // 消えた階層の分だけ左を削る（横すべり）。
    tree_spans.extend(name_spans);
    let content = clip_left(tree_spans, shift);

    // フォルダの下に印・切り取り中の物があれば、右の欄の前に数を出す（親の階層からも分かるように）。
    let mut summary: Vec<Span<'static>> = Vec::new();
    if level && matches!(row.kind, RowKind::Node(_)) && node.is_dir_like() {
        let (folders, files, cut) = app.marks_under(&node.path);
        let mut parts = Vec::new();
        if folders > 0 {
            parts.push(format!("フォルダ {folders} 件"));
        }
        if files > 0 {
            parts.push(format!("ファイル {files} 件"));
        }
        if folders + files > 0 {
            summary.push(Span::styled(
                format!("● {}", parts.join("/")),
                Style::new().fg(if selected { pal::SEL_FILE } else { pal::HIT }).add_modifier(Modifier::BOLD),
            ));
        }
        if cut > 0 {
            let sep = if summary.is_empty() { "" } else { "/" };
            summary.push(Span::styled(
                format!("{sep}切り取り {cut} 件"),
                Style::new().fg(if selected { pal::SEL_META } else { pal::META }).add_modifier(Modifier::ITALIC),
            ));
        }
        if !summary.is_empty() {
            summary.push(Span::raw("  "));
        }
    }
    let sw = spans_width(&summary);

    // 名前が右の欄にかぶらないように切り詰める。
    let room = width.saturating_sub(2 + sw + right.width() + 1);
    let content = clip_right(content, room);
    let used = 2 + spans_width(&content);
    spans.extend(content);
    if !right.is_empty() {
        spans.push(Span::raw(" ".repeat(width.saturating_sub(used + sw + right.width()))));
        spans.extend(summary);
    } else if !summary.is_empty() {
        spans.push(Span::raw(" ".repeat(width.saturating_sub(used + sw))));
        spans.extend(summary);
    }
    if !right.is_empty() {
        let meta = if selected { pal::SEL_META } else { pal::META };
        spans.push(Span::styled(right, tint(Style::new().fg(meta))));
    }

    let mut line = Line::from(spans);
    if selected {
        let used = spans_width(&line.spans);
        if used < width {
            line.spans.push(Span::raw(" ".repeat(width - used)));
        }
        line = line.style(Style::new().bg(pal::SEL_BG));
    }
    line
}

fn name_style(node: &Node, selected: bool) -> Style {
    let mut s = match node.kind {
        Kind::Dir => Style::new().fg(if selected { pal::SEL_DIR } else { pal::DIR }).add_modifier(Modifier::BOLD),
        Kind::Symlink { to_dir: true } => Style::new().fg(pal::LINK).add_modifier(Modifier::BOLD | Modifier::ITALIC),
        Kind::Symlink { to_dir: false } => Style::new().fg(pal::LINK).add_modifier(Modifier::ITALIC),
        Kind::File if node.exec => Style::new().fg(pal::EXEC),
        Kind::File => Style::new().fg(if selected { pal::SEL_FILE } else { pal::FILE }),
        Kind::Other => Style::new().fg(pal::WARN),
    };
    if node.hidden && !selected {
        s = fade_style(s, 0.3);
    }
    if selected {
        s = s.add_modifier(Modifier::BOLD);
    }
    s
}

// ── 下の帯 ─────────────────────────────────────

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let width = area.width as usize;
    let badge = |t: &str, bg: Color| {
        Span::styled(format!(" {t} "), Style::new().bg(bg).fg(pal::BADGE_FG).add_modifier(Modifier::BOLD))
    };
    // 実行する前の確認。
    if let Some(c) = &app.confirm {
        let spans = vec![
            badge(c.title, if c.danger { pal::ERROR } else { pal::ACCENT }),
            Span::styled(format!(" {}", c.detail), Style::new().fg(pal::SEL_FILE)),
            Span::styled(c.note.map(|n| format!("  {n}")).unwrap_or_default(), Style::new().fg(pal::ERROR).add_modifier(Modifier::BOLD)),
            Span::styled("  よろしいですか？", Style::new().fg(pal::WARN).add_modifier(Modifier::BOLD)),
        ];
        frame.render_widget(Paragraph::new(Line::from(clip_right(spans, width))).style(Style::new().bg(pal::BAR_BG)), area);
        return;
    }
    // 名前の入力欄（カーソルの位置の文字を反転して見せる）。
    if let Some(p) = &app.name_input {
        let text: Vec<char> = p.input.text.chars().collect();
        let c = p.input.cursor.min(text.len());
        let before: String = text[..c].iter().collect();
        let at: String = text.get(c).map(|ch| ch.to_string()).unwrap_or_else(|| " ".into());
        let after: String = text.get(c + 1..).map(|t| t.iter().collect()).unwrap_or_default();
        let st = Style::new().fg(pal::SEL_FILE).add_modifier(Modifier::BOLD);
        let spans = vec![
            badge(p.kind.label(), pal::ACCENT),
            Span::raw(" "),
            Span::styled(before, st),
            Span::styled(at, st.add_modifier(Modifier::REVERSED)),
            Span::styled(after, st),
            // 入力を受け付けなかった理由など（入力欄で隠れないように、右に出す）。
            Span::styled(app.message().map(|m| format!("   {m}")).unwrap_or_default(), Style::new().fg(pal::WARN).add_modifier(Modifier::BOLD)),
        ];
        frame.render_widget(Paragraph::new(Line::from(clip_right(spans, width))).style(Style::new().bg(pal::BAR_BG)), area);
        return;
    }
    // 絞り込みの入力中は、下の帯を入力欄にする。
    if let Some(f) = &app.filter {
        let key = Style::new().fg(pal::ACCENT);
        let txt = Style::new().fg(pal::META);
        let spans = vec![
            Span::styled(" 絞り込み ", Style::new().bg(pal::ACCENT).fg(pal::BADGE_FG).add_modifier(Modifier::BOLD)),
            Span::raw(" "),
            Span::styled(f.query.clone(), Style::new().fg(pal::SEL_FILE).add_modifier(Modifier::BOLD)),
            Span::styled("▏", key),
            Span::styled(
                if f.keep.is_empty() { "  一致なし".to_string() } else { format!("  {} 件", f.keep.len()) },
                if f.keep.is_empty() { Style::new().fg(pal::ERROR) } else { txt },
            ),
        ];
        let _ = width;
        frame.render_widget(Paragraph::new(Line::from(spans)).style(Style::new().bg(pal::BAR_BG)), area);
        return;
    }
    let spans: Vec<Span> = if let Some(msg) = app.message() {
        vec![Span::styled(format!(" {msg}"), Style::new().fg(pal::WARN).add_modifier(Modifier::BOLD))]
    } else if let Some(id) = app.selected() {
        let node = app.tree.get(id);
        let kind = match node.kind {
            Kind::Dir => "フォルダ",
            Kind::Symlink { to_dir: true } => "リンク",
            Kind::Symlink { to_dir: false } => "リンク",
            Kind::File if node.exec => "実行ファイル",
            Kind::File => "ファイル",
            Kind::Other => "特殊ファイル",
        };
        // 権限と所有者（グループが所有者と違えば「所有者:グループ」）。
        let user = sysinfo::user_name(node.uid);
        let group = sysinfo::group_name(node.gid);
        let owner = if user == group { user } else { format!("{user}:{group}") };
        vec![
            Span::styled(format!(" {kind}"), Style::new().fg(pal::ACCENT)),
            Span::styled(
                format!("  {}  {}", size_text(node).trim(), date_text(node.modified)),
                Style::new().fg(pal::META),
            ),
            Span::styled(format!("  {}  {owner}", sysinfo::perm_string(node.mode)), Style::new().fg(pal::DIM)),
            // z・Z で計算した合計（右の欄は項目のままにして、ここに出す）。
            Span::styled(
                node.deep_size.filter(|_| node.is_dir_like()).map(|d| format!("  合計 {}", human_size(d))).unwrap_or_default(),
                Style::new().fg(pal::WARN),
            ),
        ]
    } else {
        vec![]
    };

    // 右端：進み具合、なければクリップボードと印の数。
    let mut spans = spans;
    let mut right: Vec<Span> = Vec::new();
    if let Some((name, done, total)) = &app.progress {
        let pct = if *total > 0 { done * 100 / total } else { 0 };
        let bar_w = 12usize;
        let filled = (pct as usize * bar_w / 100).min(bar_w);
        right.push(Span::styled(format!("{name} "), Style::new().fg(pal::META)));
        right.push(Span::styled("━".repeat(filled), Style::new().fg(pal::ACCENT)));
        right.push(Span::styled("━".repeat(bar_w - filled), Style::new().fg(pal::BRANCH[0])));
        right.push(Span::styled(format!(" {pct:>3}% "), Style::new().fg(pal::SEL_FILE)));
    } else {
        if let Some(n) = app.sizing_count() {
            right.push(Span::styled(
                format!("合計サイズを計算中 {} 件  ", crate::app::with_commas(n)),
                Style::new().fg(pal::WARN),
            ));
        }
        if !app.marked.is_empty() {
            right.push(Span::styled(format!("● 選択 {} 件  ", app.marked.len()), Style::new().fg(pal::HIT)));
        }
        if let Some(c) = &app.clipboard {
            let what = if c.cut { "切り取り" } else { "コピー" };
            right.push(Span::styled(format!("{what} {} 件 ", c.paths.len()), Style::new().fg(pal::META)));
        }
    }
    // キーの一覧を閉じているときは、右下の隅に出し方を出す。
    if !app.show_keys {
        right.push(Span::styled("? ", Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD)));
        right.push(Span::styled("ヘルプ ", Style::new().fg(pal::HELP_TEXT)));
    }
    let used = spans_width(&spans);
    let rw = spans_width(&right);
    if !right.is_empty() && used + rw < width {
        spans.push(Span::raw(" ".repeat(width - used - rw)));
        spans.extend(right);
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(pal::BAR_BG)),
        area,
    );
}


// ── 下のキーの一覧 ──────────────────────────────

/// ふだんのキーの一覧：分類を横に並べ、その中を縦に並べる（キーと説明の位置をそろえる）。
/// 幅が足りなければ、分類を次の段へ送る。`admin`（root 権限）のときは、ファイルを変えるキーを出さない。
fn help_grid(groups: &[(&str, &[(&str, &str)])], width: usize, admin: bool) -> Vec<Line<'static>> {
    const HIDE_ADMIN: &[&str] = &["T", "B", "N"];
    let groups: Vec<(&str, Vec<(&str, &str)>)> = groups
        .iter()
        .filter(|(name, _)| !(admin && *name == "ファイル"))
        .map(|(name, items)| (*name, items.iter().copied().filter(|(k, _)| !(admin && HIDE_ADMIN.contains(k))).collect()))
        .collect();
    let key_st = Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD);
    let desc_st = Style::new().fg(pal::HELP_TEXT);
    let head_st = Style::new().fg(pal::TAB).add_modifier(Modifier::BOLD);
    let kw = groups.iter().flat_map(|(_, it)| it.iter().map(|(k, _)| k.width())).max().unwrap_or(0);
    // 分類ごとの列の幅（キー＋空白＋いちばん長い説明＋間）。
    let col_w = |items: &[(&str, &str)]| kw + 1 + items.iter().map(|(_, d)| d.width()).max().unwrap_or(0) + 4;
    let mut lines = vec![Line::styled("─".repeat(width), Style::new().fg(pal::BRANCH[0]))];
    let mut i = 0;
    while i < groups.len() {
        // この段に入る分類。
        let mut band = vec![i];
        let mut used = 1 + col_w(&groups[i].1);
        while i + band.len() < groups.len() {
            let w = col_w(&groups[i + band.len()].1);
            if used + w > width {
                break;
            }
            used += w;
            band.push(i + band.len());
        }
        let rows = band.iter().map(|&g| groups[g].1.len()).max().unwrap_or(0);
        let mut head = vec![Span::raw(" ")];
        for &g in &band {
            let w = col_w(&groups[g].1);
            head.push(Span::styled(pad_to(groups[g].0, w), head_st));
        }
        lines.push(Line::from(head));
        for r in 0..rows {
            let mut spans = vec![Span::raw(" ")];
            for &g in &band {
                let w = col_w(&groups[g].1);
                match groups[g].1.get(r) {
                    Some((k, d)) => {
                        spans.push(Span::styled(pad_to(k, kw + 1), key_st));
                        spans.push(Span::styled(pad_to(d, w - kw - 1), desc_st));
                    }
                    None => spans.push(Span::raw(" ".repeat(w))),
                }
            }
            lines.push(Line::from(spans));
        }
        i += band.len();
    }
    lines
}

/// キーの一覧を、幅に合わせて折り返した行にする。
fn key_lines(items: &[(&str, &str)], width: usize) -> Vec<Line<'static>> {
    let key = Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD);
    let txt = Style::new().fg(pal::META);
    let mut lines = Vec::new();
    let mut cur: Vec<Span<'static>> = vec![Span::raw(" ")];
    let mut w = 1;
    for (k, d) in items {
        let item_w = k.width() + 1 + d.width();
        let gap = if w > 1 { 3 } else { 0 };
        if w + gap + item_w > width && w > 1 {
            lines.push(Line::from(std::mem::replace(&mut cur, vec![Span::raw(" ")])));
            w = 1;
        }
        if w > 1 {
            cur.push(Span::raw("   "));
            w += 3;
        }
        cur.push(Span::styled(k.to_string(), key));
        cur.push(Span::styled(format!(" {d}"), txt));
        w += item_w;
    }
    if w > 1 {
        lines.push(Line::from(cur));
    }
    lines
}

// ── 一番上：名前とタブ ──────────────────────────────

/// 名前の帯（「kozues」）。
fn brand() -> Span<'static> {
    Span::styled(" \u{f0645} kozues ", Style::new().bg(pal::ACCENT).fg(pal::BADGE_FG).add_modifier(Modifier::BOLD))
}

/// タブが 2 つ以上のとき：1 行目に名前の帯とタブの名前、2 行目にタブの下の線。
/// タブは「下の線と、右端から立ち上がる縦の線」で区切る（囲まない）。色を変えるのは文字だけ。
fn draw_top(frame: &mut Frame, app: &App, top: Rect, rule: Rect) {
    let width = top.width as usize;
    let line_st = Style::new().fg(pal::META);
    let b = brand();
    let lead = b.content.width() + 3;
    let mut row1: Vec<Span<'static>> = vec![b, Span::raw("   ")];
    let mut row2: Vec<Span<'static>> = vec![Span::raw(" ".repeat(lead))];
    for (i, name) in app.tab_labels().iter().enumerate() {
        let active = i == app.active_tab;
        let text_st = if active {
            Style::new().fg(pal::TAB).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(pal::META)
        };
        let label = format!(" {} {} ", i + 1, name);
        let w = label.width();
        row1.push(Span::styled(label, text_st));
        row1.push(Span::styled("│", line_st));
        row1.push(Span::raw("  "));
        row2.push(Span::styled("─".repeat(w), line_st));
        row2.push(Span::styled("╯", line_st));
        row2.push(Span::raw("  "));
    }
    frame.render_widget(Paragraph::new(Line::from(clip_right(row1, width))), top);
    frame.render_widget(Paragraph::new(Line::from(clip_right(row2, width))), rule);
}

// ── 一覧の窓（ゴミ箱・ブックマーク）──────────────────────

fn draw_list(frame: &mut Frame, app: &mut App, body: Rect) {
    let icons = app.icons;
    let Some(l) = app.list.as_mut() else { return };
    let is_trash = matches!(l.kind, ListKind::Trash(_));
    let is_info = matches!(l.kind, ListKind::Info);
    // 枠で囲まず、少し明るい面に、見出しと細い区切り線を置く。
    let w = body.width.saturating_sub(8).min(96);
    let h = (l.rows.len().min(u16::MAX as usize - 4) as u16 + 4).clamp(6, body.height.saturating_sub(1).max(6));
    let area = Rect { x: body.x + (body.width.saturating_sub(w)) / 2, y: body.y, width: w, height: h.min(body.height) };
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(Style::new().bg(pal::BAR_BG)), area);
    let inner = Rect { x: area.x + 2, y: area.y + 1, width: area.width.saturating_sub(4), height: area.height.saturating_sub(1) };
    let width = inner.width as usize;

    let (icon, title, empty) = match l.kind {
        ListKind::Trash(_) => ("\u{f1f8}", "ゴミ箱", "ゴミ箱は空です"),
        ListKind::Bookmarks => ("\u{f02e}", "ブックマーク", "ブックマークはありません（B で追加）"),
        ListKind::Info => ("\u{f05a}", "詳しい情報", ""),
        ListKind::Devices(_) => ("\u{f02ca}", "デバイス", "デバイスはありません"),
        ListKind::Network(_) => ("\u{f0318}", "ネットワーク", "接続先はありません（a で追加）"),
        ListKind::Open(..) => ("\u{f08e}", "開くアプリ", ""),
    };
    let icon = if icons == IconSet::Plain { String::new() } else { format!("{icon}  ") };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(format!("{icon}{title}"), Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(
                if is_info {
                    String::new()
                } else if l.picked.is_empty() {
                    format!("   {} 件", l.rows.len())
                } else {
                    format!("   {} 件 · 選択 {} 件", l.rows.len(), l.picked.len())
                },
                Style::new().fg(pal::META),
            ),
        ]),
        Line::styled("─".repeat(width), Style::new().fg(pal::BRANCH[0])),
    ];
    let list_h = (inner.height as usize).saturating_sub(lines.len());
    if l.rows.is_empty() {
        lines.push(Line::styled(format!("  {empty}"), Style::new().fg(pal::DIM).add_modifier(Modifier::ITALIC)));
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }
    l.selected = l.selected.min(l.rows.len() - 1);
    if l.selected < l.offset {
        l.offset = l.selected;
    } else if l.selected >= l.offset + list_h {
        l.offset = l.selected + 1 - list_h;
    }
    // 名前の欄の幅をそろえて、場所を右に並べる。
    let name_w = l.rows.iter().map(|r| r.title.width()).max().unwrap_or(0).min(width / 2).max(8);
    for (i, r) in l.rows.iter().enumerate().skip(l.offset).take(list_h) {
        // 詳しい情報の窓は、選ぶ行がないので帯を出さない。
        let selected = i == l.selected && !is_info;
        let bar = if selected { Span::styled("▎", Style::new().fg(pal::ACCENT)) } else { Span::raw(" ") };
        // ブックマークは番号（1〜9 で移れる）。ゴミ箱は、選んだ行に「●」。
        let picked = is_trash && l.picked.contains(&i);
        let num = if picked {
            "● ".to_string()
        } else if matches!(l.kind, ListKind::Bookmarks | ListKind::Open(..)) && i < 9 {
            format!("{} ", i + 1)
        } else {
            "  ".to_string()
        };
        let name_st = Style::new().fg(if selected { pal::SEL_FILE } else { pal::FILE }).add_modifier(Modifier::BOLD);
        let detail_st = Style::new().fg(if selected { pal::SEL_META } else { pal::META });
        let name = truncate_to(&r.title, name_w);
        let spans = vec![
            bar,
            Span::styled(num, Style::new().fg(if picked { pal::HIT } else if selected { pal::SEL_FILE } else { pal::DIM })),
            Span::styled(pad_to(&name, name_w), name_st),
            Span::styled(format!("   {}", r.detail), detail_st),
        ];
        let mut line = Line::from(clip_right(spans, width));
        if selected {
            let used = spans_width(&line.spans);
            if used < width {
                line.spans.push(Span::raw(" ".repeat(width - used)));
            }
            line = line.style(Style::new().bg(pal::SEL_BG));
        }
        lines.push(line);
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// 表示の幅 `w` に切り詰める（はみ出たら「…」）。
fn truncate_to(s: &str, w: usize) -> String {
    let spans = clip_right(vec![Span::raw(s.to_string())], w);
    spans.iter().map(|s| s.content.as_ref()).collect()
}

/// 表示の幅 `w` まで空白で埋める。
fn pad_to(s: &str, w: usize) -> String {
    format!("{s}{}", " ".repeat(w.saturating_sub(s.width())))
}

// ── 絞り込みの色付け ────────────────────────────

/// 一致した文字（`idx` は文字の番号）に色を付けて、Span に分ける。
fn highlight_spans(text: &str, idx: &[usize], base: Style) -> Vec<Span<'static>> {
    let hit = base.fg(pal::HIT).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut buf_hit = false;
    for (i, ch) in text.chars().enumerate() {
        let is_hit = idx.binary_search(&i).is_ok();
        if is_hit != buf_hit && !buf.is_empty() {
            out.push(Span::styled(std::mem::take(&mut buf), if buf_hit { hit } else { base }));
        }
        buf_hit = is_hit;
        buf.push(ch);
    }
    if !buf.is_empty() {
        out.push(Span::styled(buf, if buf_hit { hit } else { base }));
    }
    out
}

// ── プレビュー ──────────────────────────────────

fn draw_preview(frame: &mut Frame, app: &App, area: Rect) {
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(Style::new().fg(pal::BRANCH[0]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(1),
        ..inner
    };
    let width = inner.width as usize;
    let height = inner.height as usize;
    if height == 0 || width == 0 {
        return;
    }
    let Some(id) = app.selected() else { return };
    let node = app.tree.get(id);
    let dim = Style::new().fg(pal::DIM).add_modifier(Modifier::ITALIC);
    let mut lines: Vec<Line> = Vec::new();

    // 見出し：色の帯に、アイコンと名前。フォルダなら「の中身」と添える。
    let badge = Style::new().bg(pal::HEAD_BG).fg(pal::SEL_FILE).add_modifier(Modifier::BOLD);
    let mut title = vec![
        Span::styled(format!(" {}", app.icons.icon(node)), badge),
        Span::styled(format!("{} ", node.name), badge),
    ];
    let meta = size_text(node);
    title.push(Span::styled(format!(" {}", meta.trim()), Style::new().fg(pal::META)));
    lines.push(Line::from(clip_right(title, width)));

    if node.is_dir_like() {
        match &node.children {
            Children::Loaded(kids) => {
                let kids: Vec<_> = kids
                    .iter()
                    .map(|&k| app.tree.get(k))
                    .filter(|n| app.show_hidden || !n.hidden)
                    .collect();
                if kids.is_empty() {
                    lines.push(Line::styled("（空）", dim));
                }
                // 見出しのフォルダから枝でつないで、中身だと分かるようにする。
                let branch = Style::new().fg(pal::BRANCH[0]);
                let room = height.saturating_sub(lines.len());
                // [・] でスクロールした分を飛ばす。
                let skip = app.preview_scroll.min(kids.len().saturating_sub(room));
                let more = kids.len().saturating_sub(skip + room);
                let take = if more > 0 { room.saturating_sub(1) } else { room };
                for (i, n) in kids.iter().enumerate().skip(skip).take(take) {
                    let last = i + 1 == kids.len();
                    let st = name_style(n, false);
                    let spans = vec![
                        Span::styled(if last { " ╰── " } else { " ├── " }, branch),
                        Span::styled(app.icons.icon(n), st),
                        Span::styled(n.name.clone(), st),
                    ];
                    lines.push(Line::from(clip_right(spans, width)));
                }
                if more > 0 {
                    lines.push(Line::from(vec![
                        Span::styled(" ╰── ", branch),
                        Span::styled(format!("… 他 {} 件", kids.len() - skip - take), dim),
                    ]));
                }
            }
            Children::Error(m) => lines.push(Line::styled(format!("⚠ 読み込めません: {m}"), Style::new().fg(pal::ERROR))),
            _ => lines.push(Line::styled("読み込み中…", dim)),
        }
    } else if !matches!(app.rows[app.cursor].kind, RowKind::Node(_)) {
        // 「読み込み中」などの行では何も出さない。
    } else {
        lines.push(Line::raw(""));
        match app.preview_of(&node.path) {
            None => lines.push(Line::styled("読み込み中…", dim)),
            Some(Preview::Empty) => lines.push(Line::styled("（空）", dim)),
            Some(Preview::Error(m)) => {
                lines.push(Line::styled(format!("⚠ 読み込めません: {m}"), Style::new().fg(pal::ERROR)))
            }
            Some(Preview::Binary { size, kind }) => {
                lines.push(Line::from(vec![
                    Span::styled(kind.to_string(), Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD)),
                    Span::styled(format!("  {}", human_size(*size)), Style::new().fg(pal::META)),
                ]));
            }
            Some(Preview::Text { lines: text, truncated, language }) => {
                if let Some(lang) = language {
                    lines[0].spans.push(Span::styled(format!("  {lang}"), Style::new().fg(pal::META)));
                }
                let room = height.saturating_sub(lines.len());
                let num_w = text.len().max(1).to_string().len();
                // [・] でスクロールした分を飛ばす。
                let skip = app.preview_scroll.min(text.len().saturating_sub(room));
                let show = (text.len() - skip).min(room);
                if skip > 0 {
                    lines[0].spans.push(Span::styled(format!("  {}/{} 行", skip + 1, text.len()), Style::new().fg(pal::META)));
                }
                for (i, l) in text.iter().enumerate().skip(skip).take(show) {
                    let mut spans = vec![Span::styled(
                        format!("{:>num_w$} ", i + 1),
                        Style::new().fg(pal::BRANCH[0]),
                    )];
                    spans.extend(l.spans.iter().cloned());
                    lines.push(Line::from(clip_right(spans, width)));
                }
                if (*truncated || text.len() > skip + show) && lines.len() < height {
                    lines.push(Line::styled("… 以下省略", dim));
                } else if *truncated && height > 2 {
                    lines.pop();
                    lines.push(Line::styled("… 以下省略", dim));
                }
            }
        }
    }
    lines.truncate(height);
    // 見出しに言語や行の位置を足したあとでも、幅に収める。
    if let Some(first) = lines.first_mut() {
        let spans = std::mem::take(&mut first.spans);
        first.spans = clip_right(spans, width);
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

// ── 下の階層まで探す検索 ────────────────────────────

fn draw_search(frame: &mut Frame, app: &mut App, body: Rect) {
    let home = app.home.to_string_lossy().into_owned();
    let w = body.width.saturating_sub(4).min(110);
    let h = body.height.saturating_sub(2).max(5).min(body.height);
    let area = Rect {
        x: body.x + (body.width - w) / 2,
        y: body.y + (body.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    };
    let icons = app.icons;
    let Some(s) = app.search.as_mut() else { return };
    let base = pretty_path(&s.base.to_string_lossy(), &home);
    let key = Style::new().fg(pal::ACCENT);
    let txt = Style::new().fg(pal::META);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal::ACCENT))
        .title(Line::from(vec![
            Span::styled(" 検索 ", Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(format!("{base} "), txt),
        ]))
        .style(Style::new().bg(pal::BAR_BG));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let width = inner.width as usize;

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(" \u{f002} ", key),
        Span::styled(s.query.clone(), Style::new().fg(pal::SEL_FILE).add_modifier(Modifier::BOLD)),
        Span::styled("▏", key),
    ]));
    let mut status = vec![Span::styled(format!(" {} / {} 件", s.matched(), s.total()), txt)];
    if s.is_scanning() {
        status.push(Span::styled("  検索中…", Style::new().fg(pal::WARN)));
    }
    let mode = if s.all { "隠し/除外: 含む" } else { "隠し/除外: 含まない" };
    let used = spans_width(&status);
    if used + mode.width() + 2 <= width {
        status.push(Span::raw(" ".repeat(width - used - mode.width() - 1)));
        status.push(Span::styled(mode, txt));
    }
    lines.push(Line::from(status));
    lines.push(Line::styled("─".repeat(width), Style::new().fg(pal::BRANCH[0])));

    let list_h = (inner.height as usize).saturating_sub(lines.len());
    let shown = s.visible(list_h);
    let sel = s.selected;
    let offset = s.offset;
    for (i, hit) in shown.iter().enumerate() {
        let selected = offset + i == sel;
        let base_style = if hit.is_dir {
            Style::new().fg(if selected { pal::SEL_DIR } else { pal::DIR }).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(if selected { pal::SEL_FILE } else { pal::FILE })
        };
        let icon = match (icons, hit.is_dir) {
            (IconSet::Plain, _) => "",
            (_, true) => "\u{f07b} ",
            (_, false) => "\u{f15b} ",
        };
        let mut spans = vec![Span::raw(" "), Span::styled(icon, base_style)];
        let mut rel = hit.rel.clone();
        if hit.is_dir {
            rel.push('/');
        }
        spans.extend(highlight_spans(&rel, &hit.indices, base_style));
        let spans = clip_right(spans, width);
        let mut line = Line::from(spans);
        if selected {
            let used = spans_width(&line.spans);
            if used < width {
                line.spans.push(Span::raw(" ".repeat(width - used)));
            }
            line = line.style(Style::new().bg(pal::SEL_BG));
        }
        lines.push(line);
    }
    if shown.is_empty() && !s.is_scanning() {
        lines.push(Line::styled(
            "  見つかりません",
            Style::new().fg(pal::DIM).add_modifier(Modifier::ITALIC),
        ));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}


// ── 色 ───────────────────────────────────────

fn fade_color(c: Color, t: f32) -> Color {
    match c {
        Color::Rgb(r, g, b) => {
            let (br, bg, bb) = pal::BG;
            let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
            Color::Rgb(mix(r, br), mix(g, bg), mix(b, bb))
        }
        other => other,
    }
}

fn fade_style(s: Style, t: f32) -> Style {
    match s.fg {
        Some(c) => s.fg(fade_color(c, t)),
        None => s,
    }
}

// ── 文字の整え ────────────────────────────────

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

/// 左から `n` 文字ぶん（表示の幅で）を削る。幅 2 の文字が途中で切れるときは空白にする。
fn clip_left(spans: Vec<Span<'static>>, mut n: usize) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    for s in spans {
        if n == 0 {
            out.push(s);
            continue;
        }
        let w = s.content.width();
        if w <= n {
            n -= w;
            continue;
        }
        let mut kept = String::new();
        for ch in s.content.chars() {
            let cw = ch.width().unwrap_or(0);
            if n == 0 {
                kept.push(ch);
            } else if cw <= n {
                n -= cw;
            } else {
                // 幅 2 の文字の右半分だけ残る。
                kept.push_str(&" ".repeat(cw - n));
                n = 0;
            }
        }
        out.push(Span::styled(kept, s.style));
    }
    out
}

/// 表示の幅 `max` に収める（はみ出たら末尾を「…」に）。
fn clip_right(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
    if spans_width(&spans) <= max {
        return spans;
    }
    let mut out = Vec::new();
    let mut w = 0;
    for s in spans {
        let sw = s.content.width();
        if w + sw < max {
            w += sw;
            out.push(s);
            continue;
        }
        let mut kept = String::new();
        for ch in s.content.chars() {
            let cw = ch.width().unwrap_or(0);
            if w + cw + 1 > max {
                break;
            }
            kept.push(ch);
            w += cw;
        }
        if max > 0 {
            kept.push('…');
        }
        out.push(Span::styled(kept, s.style));
        break;
    }
    out
}

fn size_text(node: &Node) -> String {
    if node.is_dir_like() {
        // 読み込む前は、裏で数えた数（読めなければ「-」）。
        return match (&node.children, node.count) {
            (Children::Loaded(k), _) => format!("{} 項目", k.len()),
            (_, Some(Some(n))) => format!("{n} 項目"),
            (_, Some(None)) => "-".into(),
            _ => String::new(),
        };
    }
    human_size(node.size)
}

pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v < 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

fn date_text(t: Option<SystemTime>) -> String {
    match t {
        Some(t) => DateTime::<Local>::from(t).format("%y-%m-%d %H:%M").to_string(),
        None => String::new(),
    }
}

/// 上の帯の場所のうち、暗くする頭の長さ（バイト）。`head`（左へ消えた祖先）が `full` の頭と
/// 同じ形のときだけ分ける（「/」や、~ に置き換えた形の違いで、文字の途中で切らない）。
fn hidden_prefix_len(full: &str, head: &str) -> usize {
    match full.strip_prefix(head) {
        Some(_) if head.is_empty() => 0,
        Some(_) if head.ends_with('/') => head.len(),
        Some(rest) if rest.starts_with('/') => head.len() + 1,
        _ => 0,
    }
}

fn pretty_path(path: &str, home: &str) -> String {
    if !home.is_empty() && home != "/" {
        if path == home {
            return "~".into();
        }
        if let Some(rest) = path.strip_prefix(home)
            && rest.starts_with('/') {
                return format!("~{rest}");
            }
    }
    path.into()
}

fn pad_left(s: &str, w: usize) -> String {
    let sw = s.width();
    if sw >= w { s.into() } else { format!("{}{s}", " ".repeat(w - sw)) }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[Span]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1536), "1.5 K");
        assert_eq!(human_size(50 * 1024 * 1024), "50 M");
    }

    #[test]
    fn clipping() {
        let s = vec![Span::raw("│   "), Span::raw("├─"), Span::raw("日本")];
        assert_eq!(text(&clip_left(s.clone(), 4)), "├─日本");
        assert_eq!(text(&clip_left(s.clone(), 7)), " 本");
        assert_eq!(text(&clip_right(s.clone(), 7)), "│   ├─…");
        assert_eq!(text(&clip_right(s, 20)), "│   ├─日本");
    }

    #[test]
    fn header_split() {
        // 以前は「/」の下の日本語の名前で、文字の途中を切って落ちていた。
        assert_eq!(hidden_prefix_len("/あ", "/"), 1);
        assert_eq!(hidden_prefix_len("~/写真/旅", "~/写真"), "~/写真/".len());
        assert_eq!(hidden_prefix_len("~/あいう", "/home"), 0);
        assert_eq!(hidden_prefix_len("/home/uu", "/home/u"), 0);
        assert_eq!(hidden_prefix_len("/x", ""), 0);
    }

    #[test]
    fn home() {
        assert_eq!(pretty_path("/home/u/x", "/home/u"), "~/x");
        assert_eq!(pretty_path("/home/uu", "/home/u"), "/home/uu");
    }
}
