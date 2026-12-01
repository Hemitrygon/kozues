//! kozues — 木をたどるファイルマネージャー。

mod app;
mod archive;
mod clipboard;
mod config;
mod devices;
mod dirsize;
mod fileops;
mod grep;
mod icons;
mod kdeconnect;
mod keymap;
mod loader;
mod network;
mod opener;
mod preview;
mod prompt;
mod search;
mod shell;
mod sort;
mod storage;
mod sysinfo;
mod tree;
mod ui;
mod watch;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use ratatui::crossterm::event::{self, Event, KeyEventKind};

use app::App;
use icons::IconSet;

const USAGE: &str = "使い方: kozues [オプション] [場所]

  場所              最初に開く場所（省略すると今いる場所）
  -a, --hidden      隠しファイルも出す
  -p, --preview     プレビューを出して起動する
  --plain           アイコンを使わない（環境変数 KOZUES_ICONS=plain でも可）
  --nerd            Nerd Font のアイコンを使う（既定）
  --cd-file FILE    q で終了したときにカーソルがあったフォルダ（ファイルの上なら、
                    それが入っているフォルダ）のパスを、FILE に書き出す
                    （--init の関数 kz が使う。ふつうは自分で指定しなくてよい）
  --init zsh|bash   シェルの関数 kz を出す。kz で起動すると、q で終了したとき、
                    ターミナルもカーソルがあったフォルダへ移る（cd する）
                    使うには ~/.zshrc（bash は ~/.bashrc）に次の 1 行を書く
                      eval \"$(kozues --init zsh)\"  # bash は --init bash
  --sample-config   設定ファイルの例を出す。~/.config/kozues/config.toml に
                    保存すると、次の起動から読み込む（必要なら書き換える）
                      kozues --sample-config > ~/.config/kozues/config.toml
  --config-dir DIR  設定ファイル（config.toml）とブックマーク（bookmarks.txt）を、
                    ~/.config/kozues の代わりに DIR から読み書きする
  -h, --help        この使い方を出す
  -V, --version     バージョンを出す

起動したら ? でキーの一覧を出し入れできます。";

/// 終わった場所へ cd するシェルの関数（zsh・bash 共通）。
const SHELL_FUNC: &str = r#"kz() {
  local f d
  f=$(mktemp) || return
  command kozues --cd-file "$f" "$@"
  d=$(cat -- "$f")
  command rm -f -- "$f"
  [ -n "$d" ] && [ -d "$d" ] && cd -- "$d"
}"#;

/// コマンドラインの引数。
struct Args {
    start: Option<PathBuf>,
    cd_file: Option<PathBuf>,
    icons: Option<IconSet>,
    hidden: bool,
    preview: bool,
}

fn parse_args(args: &[String]) -> Result<Args> {
    let mut a = Args { start: None, cd_file: None, icons: None, hidden: false, preview: false };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            // 「--」のあとは全て場所（「-」で始まる名前のフォルダを開くとき）。
            "--" => {
                if let Some(s) = it.next() {
                    a.start = Some(PathBuf::from(s));
                }
                if it.next().is_some() {
                    anyhow::bail!("場所は 1 つだけです\n\n{USAGE}");
                }
            }
            "-a" | "--hidden" => a.hidden = true,
            "-p" | "--preview" => a.preview = true,
            "--plain" => a.icons = Some(IconSet::Plain),
            "--nerd" => a.icons = Some(IconSet::Nerd),
            "--cd-file" => a.cd_file = Some(PathBuf::from(it.next().context("--cd-file のあとにファイルを書いてください")?)),
            "--config-dir" => config::set_config_dir(PathBuf::from(it.next().context("--config-dir のあとにフォルダを書いてください")?)),
            s if s.starts_with('-') && s != "-" => anyhow::bail!("知らないオプションです: {s}\n\n{USAGE}"),
            s if a.start.is_some() => anyhow::bail!("場所は 1 つだけです: {s}\n\n{USAGE}"),
            s => a.start = Some(PathBuf::from(s)),
        }
    }
    Ok(a)
}

fn main() -> Result<()> {
    // 検索などで多く使ったメモリを、使い終わったら OS に返せるように。
    // SAFETY: main の始めで、まだほかのスレッドを立てていない。
    unsafe { sysinfo::tune_malloc() };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("kozues {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--init") {
        match args.get(i + 1).map(String::as_str) {
            Some("zsh" | "bash") | None => println!("{SHELL_FUNC}"),
            Some(s) => anyhow::bail!("--init の指定は zsh か bash です: {s}"),
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--sample-config") {
        print!("{}", config::SAMPLE);
        return Ok(());
    }
    let a = parse_args(&args)?;
    let (mut cfg, cfg_err) = config::Config::load();
    // 引数で指定したものは、設定ファイルより優先。
    cfg.show_hidden |= a.hidden;
    cfg.preview |= a.preview;
    // アイコン：引数 → 環境変数 → 設定ファイルの順に優先。
    let icons = a.icons.unwrap_or_else(|| match std::env::var("KOZUES_ICONS").as_deref() {
        Ok("plain") => IconSet::Plain,
        Ok("nerd") => IconSet::Nerd,
        _ if cfg.icons == "plain" => IconSet::Plain,
        _ => IconSet::Nerd,
    });
    let start = match a.start {
        Some(p) => p,
        None => std::env::current_dir().context("今いる場所が分かりません")?,
    };
    let mut start = start
        .canonicalize()
        .with_context(|| format!("開けません: {}", start.display()))?;
    if !start.is_dir()
        && let Some(p) = start.parent()
    {
        start = p.to_path_buf();
    }

    let mut app = App::new(start, icons, &cfg);
    if let Some(e) = cfg_err {
        app.flash(e);
    }
    // 画像の描き方（kitty・sixel など）を端末に問い合わせる。画面の準備（raw モード）の前に行う
    // （問い合わせは自分で raw モードを入れて戻すので、あとで行うと画面の raw モードまで戻してしまう）。
    app.picker = Some(image_picker());
    let mut terminal = ratatui::init();
    let result = run(&mut terminal, &mut app);
    ratatui::restore();
    show_cursor();
    // シェルの関数から呼ばれたときは、終わった場所を書いておく（関数がそこへ cd する）。
    if let Some(f) = a.cd_file {
        let _ = std::fs::write(f, app.exit_dir().to_string_lossy().as_bytes());
    }
    result
}

/// 画像の描き方を決める。問い合わせに答える端末（Konsole・kitty・WezTerm など）のときだけ問い合わせ、
/// ほかは文字の半分のブロックで描く（答えない端末では、待たされるうえ、待つ係が最初のキーを吸ってしまうため）。
fn image_picker() -> ratatui_image::picker::Picker {
    use ratatui_image::picker::{Picker, cap_parser::QueryStdioOptions};
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let term = var("TERM");
    let answers = std::env::var_os("TMUX").is_none()
        && (std::env::var_os("KONSOLE_VERSION").is_some()
            || std::env::var_os("KITTY_WINDOW_ID").is_some()
            || std::env::var_os("WEZTERM_EXECUTABLE").is_some()
            || matches!(var("TERM_PROGRAM").as_str(), "WezTerm" | "iTerm.app" | "ghostty")
            || term.contains("kitty")
            || term.contains("foot")
            || term.contains("ghostty"));
    if !answers {
        return Picker::halfblocks();
    }
    let opts = QueryStdioOptions { timeout: Duration::from_millis(500), ..Default::default() };
    Picker::from_query_stdio_with_options(opts).unwrap_or_else(|_| Picker::halfblocks())
}

fn show_cursor() {
    use ratatui::crossterm::{cursor::Show, execute};
    let _ = execute!(std::io::stdout(), Show);
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<()> {
    let mut dirty = true;
    loop {
        if app.drain_loader() {
            dirty = true;
        }
        if app.update_context() {
            dirty = true;
        }
        if app.animating() {
            dirty = true;
        }
        if app.tick_search() {
            dirty = true;
        }
        if app.tick_grep() {
            dirty = true;
        }
        if app.update_preview() {
            dirty = true;
        }
        if app.update_ops() {
            dirty = true;
        }
        if app.update_sizes() {
            dirty = true;
        }
        if app.update_network() {
            dirty = true;
        }
        if app.update_mount() {
            dirty = true;
        }
        if app.update_counts() {
            dirty = true;
        }
        if app.usage_tick() {
            dirty = true;
        }
        app.update_watch();
        if app.message_expired() {
            app.clear_message();
            dirty = true;
        }
        if dirty {
            terminal.draw(|f| ui::draw(f, app))?;
            dirty = false;
        }

        // 動きの途中は 1 こま（約 16ms）ごとに描き直す。
        let wait = if app.full_redraw {
            // 前の画像を消す描き直しは、待たずにすぐ行う。
            0
        } else if app.animating() || app.search.is_some() || app.grep.is_some() {
            16
        } else {
            40
        };
        if event::poll(Duration::from_millis(wait))? {
            // 溜まっているキーは、描く前にまとめて受け取る（押し続けたときに遅れないように）。
            let mut n = 0;
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        app.handle_key(key);
                        dirty = true;
                    }
                    Event::Resize(..) => dirty = true,
                    _ => {}
                }
                n += 1;
                // 画面を閉じる頼み（シェルなど）が出たら、そこで止める。
                if n >= 64 || app.quit || app.pending_shell.is_some() || app.pending_terminal.is_some() || app.pending_admin.is_some() || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }

        if let Some((dir, id)) = app.pending_shell.take() {
            ratatui::restore();
            // TUI の間は文字のカーソルを隠しているので、シェルの前に出し直す。
            show_cursor();
            let res = shell::run_shell(&dir);
            *terminal = ratatui::init();
            terminal.clear()?;
            // 端末が画面を切り替えると、送った画像を忘れることがあるので、作り直させる。
            app.image_state.borrow_mut().take();
            match res {
                Err(e) => app.flash(format!("ターミナルを開けません: {e}")),
                Ok(last) => app.after_shell(id, last),
            }
            dirty = true;
        }

        if let Some((args, file)) = app.pending_terminal.take() {
            ratatui::restore();
            show_cursor();
            let res = opener::run_terminal(&args, &file);
            *terminal = ratatui::init();
            terminal.clear()?;
            // 端末が画面を切り替えると、送った画像を忘れることがあるので、作り直させる。
            app.image_state.borrow_mut().take();
            app.after_editor(res);
            dirty = true;
        }

        if let Some(dir) = app.pending_admin.take() {
            ratatui::restore();
            show_cursor();
            let icons = if app.icons == IconSet::Plain { "--plain" } else { "--nerd" };
            let res = shell::run_admin(&dir, &[icons.to_string()]);
            *terminal = ratatui::init();
            terminal.clear()?;
            // 端末が画面を切り替えると、送った画像を忘れることがあるので、作り直させる。
            app.image_state.borrow_mut().take();
            match res {
                Err(e) => app.flash(format!("root 権限で開けません: {e}")),
                Ok(ok) => app.after_admin(ok),
            }
            dirty = true;
        }

        if app.full_redraw {
            app.full_redraw = false;
            terminal.clear()?;
            dirty = true;
        }

        if app.quit {
            return Ok(());
        }
    }
}
