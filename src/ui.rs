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
    /// ヘルプ・プレビュー・上下分割の仕切りの線（枝より少し明るく）。
    pub const DIVIDER: Color = Color::Rgb(112, 122, 168);
    /// ヘルプのキーの札（地と字）・説明・見出し（目に優しいよう控えめに）。
    pub const KEYCAP_BG: Color = Color::Rgb(44, 49, 72);
    pub const KEYCAP_FG: Color = Color::Rgb(200, 210, 240);
    pub const HELP_DESC: Color = Color::Rgb(140, 147, 178);
    pub const HELP_HEAD: Color = Color::Rgb(190, 165, 120);
    /// ツリーの日時：1 時間以内・1 週間以内（それより古い物は META）。
    pub const DATE_NEW: Color = Color::Rgb(125, 207, 255);
    pub const DATE_WEEK: Color = Color::Rgb(134, 142, 176);
}

const SIZE_W: usize = 9;
/// 今いるフォルダの外の行を、どれだけ暗くするか（0〜1）。
const DIM_ROW: f32 = 0.55;
/// 日時の欄（「2 分前」「11 か月前」）。
const DATE_W: usize = 9;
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
            ListKind::Devices(..) => FOOTER_DEVICES,
            ListKind::Network(_) => FOOTER_NETWORK,
            ListKind::Open(..) => FOOTER_OPEN,
        }
    } else if app.name_input.is_some() {
        FOOTER_PROMPT
    } else if app.search.is_some() {
        FOOTER_SEARCH
    } else if app.grep.is_some() {
        crate::keymap::FOOTER_GREP
    } else if app.filter.is_some() {
        FOOTER_FILTER
    } else {
        &[]
    };
    let width = frame.area().width as usize;
    let keys = match (app.show_keys, items.is_empty()) {
        // 確認（ゴミ箱へ など）のキーは、キーの一覧を閉じていても出す（答え方が分かるように）。
        (false, _) if app.confirm.is_some() => key_lines(items, width),
        (false, _) => Vec::new(),
        // ふだんは、分類ごとの表。
        (true, true) => {
            let mut l = help_grid(HELP_GROUPS, width, app.admin);
            l.extend(storage_lines(&app.disks, width));
            l
        }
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
            Span::styled("─".repeat(w.saturating_sub(3)), Style::new().fg(pal::DIVIDER)),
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
    let had_image = app.image_drawn.borrow_mut().take();
    if let Some(p) = preview_area {
        app.preview_height = p.height as usize;
        draw_preview(frame, app, p);
    }
    // 画像が消えた・別の画像になった・場所や大きさが変わったときは、端末に残った前の画像を消すため、画面全体を描き直す。
    if had_image.is_some() && *app.image_drawn.borrow() != had_image {
        app.full_redraw = true;
    }
    // 画像を出していないときは、縮めた画像の写しを放す。
    if app.image_drawn.borrow().is_none() {
        app.image_state.borrow_mut().take();
    }
    draw_footer(frame, app, footer);
    if app.search.is_some() {
        draw_search(frame, app, body);
    }
    if app.grep.is_some() {
        draw_grep(frame, app, body);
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
    let mut spans: Vec<Span<'static>> = if with_brand {
        let mut v = brand(app.usage.disk);
        v.push(Span::raw(" "));
        v
    } else { vec![Span::raw(" ")] };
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
    // 日時（「2 分前」の形）と、その色（新しいほど明るい）。
    let mut date: Option<(String, Color)> = None;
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
                let (text, color) = relative_date(node.modified, SystemTime::now());
                date = Some((format!("{}  ", pad_left(&text, DATE_W)), color));
            } else {
                right.push_str("  ");
            }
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
    let date_w = date.as_ref().map_or(0, |(t, _)| t.width());
    let room = width.saturating_sub(2 + sw + right.width() + date_w + 1);
    let content = clip_right(content, room);
    let used = 2 + spans_width(&content);
    spans.extend(content);
    if !right.is_empty() {
        spans.push(Span::raw(" ".repeat(width.saturating_sub(used + sw + right.width() + date_w))));
        spans.extend(summary);
    } else if !summary.is_empty() {
        spans.push(Span::raw(" ".repeat(width.saturating_sub(used + sw))));
        spans.extend(summary);
    }
    if !right.is_empty() {
        let meta = if selected { pal::SEL_META } else { pal::META };
        spans.push(Span::styled(right, tint(Style::new().fg(meta))));
    }
    if let Some((text, color)) = date {
        let color = if selected { pal::SEL_META } else { color };
        spans.push(Span::styled(text, tint(Style::new().fg(color))));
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
/// 幅に余裕があれば、分類を何列かに分けて行の数を減らす（ツリーの欄を広く取るため）。
/// どう分けても入らなければ、分類を次の段へ送る。`admin`（root 権限）のときは、ファイルを変えるキーを出さない。
fn help_grid(groups: &[(&str, &[(&str, &str)])], width: usize, admin: bool) -> Vec<Line<'static>> {
    const HIDE_ADMIN: &[&str] = &["T", "B", "N"];
    let groups: Vec<(&str, Vec<(&str, &str)>)> = groups
        .iter()
        .filter(|(name, _)| !(admin && *name == "ファイル"))
        .map(|(name, items)| (*name, items.iter().copied().filter(|(k, _)| !(admin && HIDE_ADMIN.contains(k))).collect()))
        .collect();
    let mut lines = vec![Line::styled("─".repeat(width), Style::new().fg(pal::DIVIDER))];
    let n = groups.len();
    // 分類 i..i+k を 1 段に並べて入る、いちばん少ない行の数（どう分けても入らなければ None）。
    let band_rows = |i: usize, k: usize| -> Option<usize> {
        let longest = groups[i..i + k].iter().map(|(_, it)| it.len()).max().unwrap_or(0).max(1);
        (1..=longest).find(|&rows| groups[i..i + k].iter().map(|(name, it)| group_width(name, it, rows)).sum::<usize>() < width)
    };
    // 段の分け方を、全体の行の数がいちばん少なくなるように選ぶ（分類は 4 つほどなので、全て試す）。
    // best[i] = 分類 i から後ろの（行の数, 最初の段に入れる分類の数, その段の行の数）。
    let mut best: Vec<(usize, usize, usize)> = vec![(0, 0, 0); n + 1];
    for i in (0..n).rev() {
        let mut pick = None;
        for k in 1..=n - i {
            let rows = match band_rows(i, k) {
                Some(r) => r,
                // 1 つでも入らなければ、1 列のまま出す（右は切れる）。
                None if k == 1 => groups[i].1.len(),
                None => break,
            };
            let total = 1 + rows + best[i + k].0;
            if pick.is_none_or(|(t, _, _)| total < t) {
                pick = Some((total, k, rows));
            }
        }
        best[i] = pick.unwrap_or((0, 1, 0));
    }
    let mut i = 0;
    while i < n {
        let (_, k, rows) = best[i];
        let band: Vec<(&str, &[(&str, &str)])> = groups[i..i + k].iter().map(|(name, it)| (*name, it.as_slice())).collect();
        lines.extend(help_band(&band, rows));
        i += k;
    }
    lines
}

/// 1 列の幅（キー＋空白＋いちばん長い説明＋間）。
fn help_col_width(items: &[(&str, &str)]) -> usize {
    // 札（キーの前後に 1 つずつ空ける）＋空白＋いちばん長い説明＋間。
    let kw = items.iter().map(|(k, _)| k.width()).max().unwrap_or(0);
    kw + 2 + 1 + items.iter().map(|(_, d)| d.width()).max().unwrap_or(0) + 3
}

/// 分類を `rows` 行ずつの列に分けたときの幅（見出しより狭くはしない）。
fn group_width(name: &str, items: &[(&str, &str)], rows: usize) -> usize {
    let w: usize = items.chunks(rows.max(1)).map(help_col_width).sum();
    w.max(name.width() + 4)
}

/// 分類を並べた 1 段：見出しの行と、`rows` 行のキー。
fn help_band(band: &[(&str, &[(&str, &str)])], rows: usize) -> Vec<Line<'static>> {
    // キーは小さな札（キーキャップ風）に。色は控えめに。
    let key_st = Style::new().bg(pal::KEYCAP_BG).fg(pal::KEYCAP_FG);
    let desc_st = Style::new().fg(pal::HELP_DESC);
    let head_st = Style::new().fg(pal::HELP_HEAD);
    let mut head = vec![Span::raw(" ")];
    let mut body: Vec<Vec<Span<'static>>> = (0..rows).map(|_| vec![Span::raw(" ")]).collect();
    for (name, items) in band {
        let gw = group_width(name, items, rows);
        head.push(Span::styled(pad_to(name, gw), head_st));
        let mut used = 0;
        for chunk in items.chunks(rows.max(1)) {
            let cw = help_col_width(chunk);
            let kw = chunk.iter().map(|(k, _)| k.width()).max().unwrap_or(0);
            for (r, line) in body.iter_mut().enumerate() {
                match chunk.get(r) {
                    Some((k, d)) => {
                        line.push(Span::styled(format!(" {k} "), key_st));
                        line.push(Span::raw(" ".repeat(kw - k.width() + 1)));
                        line.push(Span::styled(pad_to(d, cw - kw - 3), desc_st));
                    }
                    None => line.push(Span::raw(" ".repeat(cw))),
                }
            }
            used += cw;
        }
        // 見出しのほうが広いときの残り。
        if gw > used {
            for line in body.iter_mut() {
                line.push(Span::raw(" ".repeat(gw - used)));
            }
        }
    }
    let mut out = vec![Line::from(head)];
    out.extend(body.into_iter().map(Line::from));
    out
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

/// 名前の帯（「kozues」）。右端の円グラフのアイコン（8 段階）で、メインのストレージの使用量を表す。
fn brand(disk: Option<(u64, u64)>) -> Vec<Span<'static>> {
    let mut text = String::from(" \u{f0645} kozues ");
    if let Some((used, total)) = disk.filter(|d| d.1 > 0) {
        text.push(pie(used as f64 / total as f64));
        text.push(' ');
    }
    vec![Span::styled(text, Style::new().bg(pal::ACCENT).fg(pal::BADGE_FG).add_modifier(Modifier::BOLD))]
}

/// 割合（0〜1）を円グラフのアイコン（Nerd Font の circle_slice_1〜8）に。少しでも使っていれば 1 段目から。
fn pie(frac: f64) -> char {
    let step = ((frac * 8.0).round() as u32).clamp(1, 8);
    char::from_u32(0xF0A9E + step - 1).unwrap_or('●')
}

/// キーの一覧の下に出す、全ての物理ストレージの使用量。横に並べ、幅が足りなければ次の段へ。
fn storage_lines(disks: &[crate::storage::Disk], width: usize) -> Vec<Line<'static>> {
    if disks.is_empty() {
        return Vec::new();
    }
    const BAR: usize = 8;
    const GAP: usize = 4;
    let head_st = Style::new().fg(pal::HELP_HEAD);
    let head = "ストレージ";
    // 見出しは 1 行、中身は次の行から（ほかの分類と同じ形）。
    let lead = 1;
    let items: Vec<Vec<Span<'static>>> = disks
        .iter()
        .map(|d| {
            let label = if d.model.is_empty() { d.name.clone() } else { d.model.clone() };
            let pct = if d.total > 0 { (d.used as f64 * 100.0 / d.total as f64).round() as usize } else { 0 };
            let filled = (pct * BAR / 100).min(BAR);
            vec![
                Span::styled(format!("{} ", d.kind.icon()), Style::new().fg(pal::ACCENT)),
                Span::styled(format!("{label} "), Style::new().fg(pal::HELP_TEXT)),
                Span::styled("━".repeat(filled), Style::new().fg(pal::ACCENT)),
                Span::styled("━".repeat(BAR - filled), Style::new().fg(pal::BRANCH[0])),
                Span::styled(format!(" {pct}% "), Style::new().fg(pal::SEL_FILE)),
                Span::styled(format!("{} / {}", human_size(d.used), human_size(d.total)), Style::new().fg(pal::META)),
            ]
        })
        .collect();
    let mut lines = vec![Line::from(vec![Span::raw(" "), Span::styled(head, head_st)])];
    let mut cur: Vec<Span<'static>> = vec![Span::raw(" ")];
    let mut w = lead;
    let mut first = true;
    for item in items {
        let iw = spans_width(&item);
        if !first && w + GAP + iw > width {
            lines.push(Line::from(std::mem::replace(&mut cur, vec![Span::raw(" ".repeat(lead))])));
            w = lead;
            first = true;
        }
        if !first {
            cur.push(Span::raw(" ".repeat(GAP)));
            w += GAP;
        }
        w += iw;
        cur.extend(item);
        first = false;
    }
    lines.push(Line::from(clip_right(cur, width)));
    lines
}

/// タブが 2 つ以上のとき：1 行目に名前の帯とタブの名前、2 行目にタブの下の線。
/// タブは「下の線と、右端から立ち上がる縦の線」で区切る（囲まない）。色を変えるのは文字だけ。
fn draw_top(frame: &mut Frame, app: &App, top: Rect, rule: Rect) {
    let width = top.width as usize;
    let line_st = Style::new().fg(pal::META);
    let mut row1 = brand(app.usage.disk);
    let lead = spans_width(&row1) + 3;
    row1.push(Span::raw("   "));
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
        ListKind::Devices(..) => ("\u{f02ca}", "デバイス", "デバイスはありません"),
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

/// フォルダの中身を ls の形に並べる：上から下へ並べ、下まで来たら右の列へ。
/// 列の数が少なくて済むよう、なるべく少ない行の数で幅に収める（高さ `room` まで）。
/// 入りきらなければ、`skip`（[・] で送った項目の数。列の頭にそろえる）から出し、最後の行に前後の残りの数を出す。
/// `widths` はそれぞれの項目の幅。項目の中身（`cell`）は、画面に出す物だけ作る（数万件のフォルダでも重くならないように）。
fn ls_grid(widths: &[usize], cell: impl Fn(usize) -> Vec<Span<'static>>, width: usize, room: usize, skip: usize, dim: Style) -> Vec<Line<'static>> {
    const GAP: usize = 3;
    let n = widths.len();
    if n == 0 || room == 0 || width < 2 {
        return Vec::new();
    }
    // 左に 1 つ空けるので、その残り。最後の列の後ろの間は要らない。
    let avail = width - 1 + GAP;
    let col_w = |start: usize, rows: usize| widths[start..(start + rows).min(n)].iter().max().copied().unwrap_or(0) + GAP;
    let fits = |rows: usize| {
        // 列の数が多すぎれば、全部を測らずに入らないと分かる。
        if n.div_ceil(rows) > avail / (GAP + 1) {
            return false;
        }
        let mut used = 0;
        let mut i = 0;
        while i < n {
            used += col_w(i, rows);
            if used > avail {
                return false;
            }
            i += rows;
        }
        true
    };
    let (rows, start) = match (1..=room).find(|&r| fits(r)) {
        Some(r) => (r, 0),
        None => {
            let r = room.saturating_sub(1).max(1);
            (r, (skip.min(n.saturating_sub(1)) / r) * r)
        }
    };
    let mut cols: Vec<(usize, usize)> = Vec::new(); // (最初の項目, 幅)
    let mut used = 0;
    let mut i = start;
    while i < n {
        let w = col_w(i, rows);
        if used + w > avail && !cols.is_empty() {
            break;
        }
        cols.push((i, w));
        used += w;
        i += rows;
    }
    let shown_end = i.min(n);
    let rest = n - shown_end;
    let mut lines = Vec::new();
    for r in 0..rows {
        let mut spans = vec![Span::raw(" ")];
        for (ci, &(c0, w)) in cols.iter().enumerate() {
            let k = c0 + r;
            if k < shown_end {
                spans.extend(cell(k));
                // 最後の列の後ろは埋めない（右端で切れて見えないように）。
                if ci + 1 < cols.len() {
                    spans.push(Span::raw(" ".repeat(w.saturating_sub(widths[k]))));
                }
            }
        }
        lines.push(Line::from(clip_right(spans, width)));
    }
    if rest > 0 || start > 0 {
        let mut note = Vec::new();
        if start > 0 {
            note.push(format!("前に {start} 件"));
        }
        if rest > 0 {
            note.push(format!("後に {rest} 件"));
        }
        lines.push(Line::styled(format!(" … {}（[ ] で送る）", note.join("・")), dim));
    }
    lines
}

fn draw_preview(frame: &mut Frame, app: &App, area: Rect) {
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(Style::new().fg(pal::DIVIDER));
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
                // 見出しに、直下のファイルの合計サイズ。
                let total: u64 = kids.iter().filter(|n| !n.is_dir_like()).map(|n| n.size).sum();
                if total > 0 {
                    lines[0].spans.push(Span::styled(format!(" · {}", human_size(total)), Style::new().fg(pal::META)));
                }
                lines.push(Line::raw(""));
                if kids.is_empty() {
                    lines.push(Line::styled("（空）", dim));
                }
                let room = height.saturating_sub(lines.len());
                let widths: Vec<usize> = kids.iter().map(|n| app.icons.icon(n).width() + n.name.width()).collect();
                let cell = |k: usize| {
                    let n = kids[k];
                    let st = name_style(n, false);
                    vec![Span::styled(app.icons.icon(n), st), Span::styled(n.name.clone(), st)]
                };
                lines.extend(ls_grid(&widths, cell, width, room, app.preview_scroll, dim));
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
            Some(Preview::Image { image, width: w, height: h, .. }) => {
                lines[0].spans.push(Span::styled(format!("  {w}×{h}"), Style::new().fg(pal::META)));
                let img_area = Rect { y: inner.y + 2, height: inner.height.saturating_sub(2), ..inner };
                // 窓（検索・一覧・確認）が上に重なるときは描かない（端末の画像は文字より上に出るため）。
                let covered = app.search.is_some() || app.grep.is_some() || app.list.is_some() || app.confirm.is_some();
                if covered {
                    lines.push(Line::styled("（画像）", dim));
                } else if img_area.height > 0
                    && let Some(picker) = &app.picker
                {
                    let mut st = app.image_state.borrow_mut();
                    if st.as_ref().is_none_or(|(p, _)| p != &node.path) {
                        *st = Some((node.path.clone(), picker.new_resize_protocol(image.clone())));
                    }
                    if let Some((_, proto)) = st.as_mut() {
                        frame.render_stateful_widget(ratatui_image::StatefulImage::default(), img_area, proto);
                        *app.image_drawn.borrow_mut() = Some((node.path.clone(), img_area));
                    }
                }
            }
            Some(Preview::Archive { entries, more, .. }) => {
                lines[0].spans.push(Span::styled(
                    format!("  {} 項目{}", entries.len(), if *more { "以上" } else { "" }),
                    Style::new().fg(pal::META),
                ));
                let room = height.saturating_sub(lines.len());
                let skip = app.preview_scroll.min(entries.len().saturating_sub(room));
                for e in entries.iter().skip(skip).take(room) {
                    let name = e.name.trim_end_matches('/');
                    let depth = name.matches('/').count().min(width / 4);
                    let leaf = name.rsplit('/').next().unwrap_or(name);
                    let (icon, st) = if e.is_dir {
                        ("\u{f024b} ", Style::new().fg(pal::DIR).add_modifier(Modifier::BOLD))
                    } else {
                        ("\u{f15b} ", Style::new().fg(pal::FILE))
                    };
                    let icon = if app.icons == IconSet::Plain { "" } else { icon };
                    let mut spans = vec![Span::raw(" ".repeat(1 + depth * 2)), Span::styled(icon, st), Span::styled(leaf.to_string(), st)];
                    if !e.is_dir {
                        let used = spans_width(&spans);
                        let sz = human_size(e.size);
                        if used + sz.width() + 2 < width {
                            spans.push(Span::raw(" ".repeat(width - used - sz.width())));
                            spans.push(Span::styled(sz, Style::new().fg(pal::META)));
                        }
                    }
                    lines.push(Line::from(clip_right(spans, width)));
                }
            }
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


// ── 中身で検索 ──────────────────────────────────

fn draw_grep(frame: &mut Frame, app: &mut App, body: Rect) {
    let home = app.home.to_string_lossy().into_owned();
    let w = body.width.saturating_sub(4).min(130);
    let h = body.height.saturating_sub(2).max(5).min(body.height);
    let area = Rect { x: body.x + (body.width - w) / 2, y: body.y + (body.height.saturating_sub(h)) / 2, width: w, height: h };
    let icons = app.icons;
    let Some(g) = app.grep.as_mut() else { return };
    let base = pretty_path(&g.base.to_string_lossy(), &home);
    let key = Style::new().fg(pal::ACCENT);
    let txt = Style::new().fg(pal::META);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(pal::ACCENT))
        .title(Line::from(vec![
            Span::styled(" 中身で検索 ", Style::new().fg(pal::ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(format!("{base} "), txt),
        ]));
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let width = inner.width as usize;

    let mut lines: Vec<Line> = vec![Line::from(vec![
        Span::styled(" \u{f002} ", key),
        Span::styled(g.query.clone(), Style::new().fg(pal::SEL_FILE).add_modifier(Modifier::BOLD)),
        Span::styled("▏", key),
    ])];
    let count = g.count();
    let more = if count >= crate::grep::MAX_HITS { " 以上" } else { "" };
    let mut status = vec![Span::styled(format!(" {count} 件{more}（{} ファイル）", crate::app::with_commas(g.files())), txt)];
    if g.scanning() {
        status.push(Span::styled("  検索中…", Style::new().fg(pal::WARN)));
    }
    let mode = if g.all { "隠し/除外: 含む" } else { "隠し/除外: 含まない" };
    let used = spans_width(&status);
    if used + mode.width() + 2 <= width {
        status.push(Span::raw(" ".repeat(width - used - mode.width() - 1)));
        status.push(Span::styled(mode, txt));
    }
    lines.push(Line::from(status));
    lines.push(Line::styled("─".repeat(width), Style::new().fg(pal::BRANCH[0])));

    let list_h = (inner.height as usize).saturating_sub(lines.len());
    g.scroll_into_view(list_h);
    let (sel, offset) = (g.selected, g.offset);
    let shown = g.slice(offset, list_h);
    let icon = if icons == IconSet::Plain { "" } else { "\u{f15b} " };
    for (i, hit) in shown.iter().enumerate() {
        let selected = offset + i == sel;
        let name_st = Style::new().fg(if selected { pal::SEL_FILE } else { pal::FILE });
        let meta_st = Style::new().fg(if selected { pal::SEL_META } else { pal::META });
        let text_st = Style::new().fg(if selected { pal::SEL_META } else { pal::HELP_TEXT });
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(icon, name_st),
            Span::styled(hit.rel.clone(), name_st),
            Span::styled(format!(":{}  ", hit.line), meta_st),
        ];
        // 一致した所に色を付ける。
        let chars: Vec<char> = hit.text.chars().collect();
        let mut pos = 0;
        for &(a, b) in &hit.ranges {
            // 範囲がおかしい物（重なり・はみ出し）は飛ばす。
            let (a, b) = (a.min(chars.len()), b.min(chars.len()));
            if a < pos || a >= b {
                continue;
            }
            if a > pos {
                spans.push(Span::styled(chars[pos..a].iter().collect::<String>(), text_st));
            }
            spans.push(Span::styled(chars[a..b].iter().collect::<String>(), text_st.fg(pal::HIT).add_modifier(Modifier::BOLD)));
            pos = b;
        }
        if pos < chars.len() {
            spans.push(Span::styled(chars[pos..].iter().collect::<String>(), text_st));
        }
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
    if shown.is_empty() && !g.scanning() {
        let msg = if g.query.is_empty() { "  探す文字を入れてください" } else { "  見つかりません" };
        lines.push(Line::styled(msg, Style::new().fg(pal::DIM).add_modifier(Modifier::ITALIC)));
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

/// 更新からの時間を「今」「2 分前」「3 時間前」「5 日前」「2 か月前」「1 年前」の形に。色は新しいほど明るい。
fn relative_date(t: Option<SystemTime>, now: SystemTime) -> (String, Color) {
    // 日時がない物（vfat の一番上など、1970-01-01 のまま）は出さない。
    let Some(t) = t.filter(|t| t.duration_since(SystemTime::UNIX_EPOCH).is_ok_and(|d| d.as_secs() > 86_400)) else {
        return (String::new(), pal::META);
    };
    let secs = now.duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    const MIN: u64 = 60;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    let text = match secs {
        s if s < MIN => "今".to_string(),
        s if s < HOUR => format!("{} 分前", s / MIN),
        s if s < DAY => format!("{} 時間前", s / HOUR),
        s if s < 30 * DAY => format!("{} 日前", s / DAY),
        s if s < 365 * DAY => format!("{} か月前", s / (30 * DAY)),
        s => format!("{} 年前", s / (365 * DAY)),
    };
    let color = match secs {
        s if s < HOUR => pal::DATE_NEW,
        s if s < DAY => pal::HELP_TEXT,
        s if s < 7 * DAY => pal::DATE_WEEK,
        _ => pal::META,
    };
    (text, color)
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

    #[test]
    fn ls_grid_layout() {
        let grid = |names: &[&str], width: usize, room: usize, skip: usize| {
            let widths: Vec<usize> = names.iter().map(|n| n.width()).collect();
            ls_grid(&widths, |k| vec![Span::raw(names[k].to_string())], width, room, skip, Style::new())
        };
        // 全て入る：上から下へ、少ない行の数で。
        let names = ["aa", "bbbb", "c", "dd", "eeeeee"];
        let lines = grid(&names, 20, 10, 0);
        let all: String = lines.iter().map(|l| text(&l.spans)).collect::<Vec<_>>().join("\n");
        for n in names {
            assert!(all.contains(n), "{all}");
        }
        assert!(lines.iter().all(|l| spans_width(&l.spans) <= 20), "{all}");
        assert!(lines.len() < names.len());
        // 1 列目は上から順に。
        assert!(text(&lines[0].spans).trim_start().starts_with("aa"));
        // 入りきらない：最後の行に残りの数、送ると前の数も。
        let many: Vec<String> = (0..100).map(|i| format!("name{i:03}")).collect();
        let refs: Vec<&str> = many.iter().map(|s| s.as_str()).collect();
        let lines = grid(&refs, 30, 5, 0);
        assert_eq!(lines.len(), 5);
        assert!(text(&lines[4].spans).contains("後に"));
        let lines = grid(&refs, 30, 5, 8);
        assert!(text(&lines[0].spans).contains("name008"), "{}", text(&lines[0].spans));
        assert!(text(&lines[4].spans).contains("前に 8 件"));
    }

    #[test]
    fn relative_dates() {
        let now = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100_000_000);
        let ago = |s: u64| relative_date(Some(now - std::time::Duration::from_secs(s)), now).0;
        assert_eq!(ago(5), "今");
        assert_eq!(ago(125), "2 分前");
        assert_eq!(ago(3 * 3600 + 5), "3 時間前");
        assert_eq!(ago(5 * 86400), "5 日前");
        assert_eq!(ago(65 * 86400), "2 か月前");
        assert_eq!(ago(800 * 86400), "2 年前");
        // 未来の日時（時計のずれ）は「今」。
        assert_eq!(relative_date(Some(now + std::time::Duration::from_secs(50)), now).0, "今");
        assert_eq!(relative_date(None, now).0, "");
        assert_eq!(relative_date(Some(SystemTime::UNIX_EPOCH), now).0, "");
        assert!(ago(11 * 30 * 86400).width() <= DATE_W);
    }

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
