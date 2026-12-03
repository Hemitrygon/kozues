//! 右側のプレビュー。ファイルを読み、色分けした行にする。裏のスレッドで動く。

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme, ThemeSet};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

/// 読み込む量の上限。
pub const MAX_BYTES: usize = 1024 * 1024;
/// 色分けする 1 行の長さの上限（バイト）。
const MAX_HIGHLIGHT_LINE: usize = 4096;
/// 出す行の上限。
pub const MAX_LINES: usize = 3000;
/// 画像として読むファイルの大きさの上限。
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// 画像を縮める大きさ（長い辺の画素数）。メモリを使いすぎないように。
const IMAGE_EDGE: u32 = 1600;
/// 圧縮ファイルの中身を読む件数。
pub const ARCHIVE_ENTRIES: usize = 3000;

/// 画像として読む拡張子か（png・jpg・jpeg・gif・webp・bmp・ico。大文字・小文字は区別しない）。
pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico"))
}

/// 画像を読んで縮める。読めなければ None（ふつうのファイルとして扱う）。
fn load_image(path: &Path, size: u64) -> Option<Preview> {
    if size > MAX_IMAGE_BYTES {
        return None;
    }
    // ふつうのファイルとして開き直す（確かめたあとに名前付きパイプなどへ差し替えられていても止まらないように）。
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::BufReader::new(f.take(MAX_IMAGE_BYTES))).with_guessed_format().ok()?;
    // 画素の多すぎる画像（展開すると巨大になる物）で、メモリを食いつぶさないように。
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let (width, height) = (img.width(), img.height());
    let image = if width > IMAGE_EDGE || height > IMAGE_EDGE { img.thumbnail(IMAGE_EDGE, IMAGE_EDGE) } else { img };
    Some(Preview::Image { image, width, height })
}

pub enum Preview {
    /// テキスト。`lines` は色分け済み（行番号は付けない。画面側が付ける）。
    /// `truncated` は MAX_LINES か MAX_BYTES で切ったとき true。
    /// `language` は色分けに使った言語の名前（例 "Rust"）。色分けしなかったら None。
    Text {
        lines: Vec<Line<'static>>,
        truncated: bool,
        language: Option<String>,
    },
    /// 文字でないファイル。`kind` は binary_kind の結果。
    Binary { size: u64, kind: &'static str },
    /// 大きさ 0 のファイル。
    Empty,
    /// 画像（縮めた物。`width`・`height` は元の大きさ）。
    Image { image: image::DynamicImage, width: u32, height: u32 },
    /// 圧縮ファイルの中身（先頭 ARCHIVE_ENTRIES 件。`more` はそれより多いとき）。
    Archive { entries: Vec<crate::archive::Entry>, more: bool },
    /// 読めなかった（メッセージは io::Error の文字列）。
    Error(String),
}

/// 色分けの道具（syntect の SyntaxSet と Theme を持つ）。作るのが重いので 1 回だけ作る。
pub struct Highlighter {
    syntax_set: SyntaxSet,
    theme: Theme,
}

impl Highlighter {
    /// SyntaxSet::load_defaults_newlines と、ThemeSet::load_defaults の "base16-ocean.dark" を使う。
    pub fn new() -> Self {
        let syntax_set = SyntaxSet::load_defaults_newlines();
        let mut theme_set = ThemeSet::load_defaults();
        let theme = theme_set
            .themes
            .remove("base16-ocean.dark")
            .expect("base16-ocean.dark theme should exist in defaults");
        Self { syntax_set, theme }
    }

    /// `text` を色分けする。言語はまず `path` の拡張子（なければファイル名そのもの。例 "Makefile"）で、
    /// 見つからなければ 1 行目（#!/bin/sh など）で決める。見つからなければ色分けせず、
    /// 文字色 Rgb(192,198,216) の 1 つの Span だけの行にして、言語は None を返す。
    /// 色分けするときは、syntect の前景色を Color::Rgb に、BOLD/ITALIC/UNDERLINE を Modifier にする。背景色は付けない。
    /// 行末の改行（\n・\r\n）は行に含めない。タブは空白 4 つにする。
    /// 返す行の数は、text の行の数と同じ（最後が改行で終わるとき、その後ろの空行は数えない）。
    pub fn highlight(&self, text: &str, path: &Path) -> (Vec<Line<'static>>, Option<String>) {
        let ext_or_name = path
            .extension()
            .and_then(|s| s.to_str())
            .or_else(|| path.file_name().and_then(|s| s.to_str()));
        let syntax = ext_or_name
            .and_then(|token| self.syntax_set.find_syntax_by_extension(token))
            .or_else(|| {
                let first_line = text.lines().next().unwrap_or("");
                self.syntax_set.find_syntax_by_first_line(first_line)
            });

        let plain_style = Style::default().fg(Color::Rgb(192, 198, 216));

        let Some(syntax) = syntax else {
            let lines = LinesWithEndings::from(text)
                .map(|line| {
                    let content = strip_line_ending(line).replace('\t', "    ");
                    Line::from(vec![Span::styled(content, plain_style)])
                })
                .collect();
            return (lines, None);
        };

        let mut h = HighlightLines::new(syntax, &self.theme);
        let mut lines = Vec::new();
        // とても長い行（圧縮した JS など）は色分けがひどく遅いので、そこから後は色分けしない。
        let mut plain = false;
        for line in LinesWithEndings::from(text) {
            plain |= line.len() > MAX_HIGHLIGHT_LINE;
            if plain {
                let content = strip_line_ending(line).replace('\t', "    ");
                lines.push(Line::from(vec![Span::styled(content, plain_style)]));
                continue;
            }
            match h.highlight_line(line, &self.syntax_set) {
                Ok(ranges) => {
                    let mut spans: Vec<Span<'static>> = Vec::with_capacity(ranges.len());
                    for (style, seg) in ranges {
                        let content = strip_line_ending(seg).replace('\t', "    ");
                        if content.is_empty() {
                            continue;
                        }
                        let mut rat_style = Style::default().fg(Color::Rgb(
                            style.foreground.r,
                            style.foreground.g,
                            style.foreground.b,
                        ));
                        if style.font_style.contains(FontStyle::BOLD) {
                            rat_style = rat_style.add_modifier(Modifier::BOLD);
                        }
                        if style.font_style.contains(FontStyle::ITALIC) {
                            rat_style = rat_style.add_modifier(Modifier::ITALIC);
                        }
                        if style.font_style.contains(FontStyle::UNDERLINE) {
                            rat_style = rat_style.add_modifier(Modifier::UNDERLINED);
                        }
                        // 同じ色が続くときは 1 つにまとめる（小さな文字列を減らす）。
                        match spans.last_mut() {
                            Some(last) if last.style == rat_style => last.content.to_mut().push_str(&content),
                            _ => spans.push(Span::styled(content, rat_style)),
                        }
                    }
                    // まとめて減った分の空きを返す（3000 行で 1 MB ほどになることがある）。
                    if spans.capacity() > spans.len() * 2 {
                        spans.shrink_to_fit();
                    }
                    lines.push(Line::from(spans));
                }
                Err(_) => {
                    let content = strip_line_ending(line).replace('\t', "    ");
                    lines.push(Line::from(vec![Span::styled(content, plain_style)]));
                }
            }
        }

        (lines, Some(syntax.name.clone()))
    }
}

fn strip_line_ending(s: &str) -> &str {
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.strip_suffix('\r').unwrap_or(s)
}

impl Default for Highlighter {
    fn default() -> Self {
        Self::new()
    }
}

/// 先頭 8000 バイトに NUL（0）があれば文字でないとみなす。
pub fn is_binary(bytes: &[u8]) -> bool {
    let check_len = bytes.len().min(8000);
    bytes[..check_len].contains(&0)
}

/// 拡張子（小文字にして比べる）からファイルの種類の名前を返す。
/// 画像: png jpg jpeg gif webp bmp ico tiff svg → "画像"
/// 音声: mp3 flac wav ogg m4a opus → "音声"
/// 動画: mp4 mkv webm mov avi → "動画"
/// 圧縮: zip tar gz xz zst 7z rar bz2 → "圧縮ファイル"
/// pdf → "PDF"
/// それ以外 → "バイナリ"
pub fn binary_kind(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return "バイナリ";
    };
    match ext.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tiff" | "svg" => "画像",
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "opus" => "音声",
        "mp4" | "mkv" | "webm" | "mov" | "avi" => "動画",
        "zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" | "bz2" => "圧縮ファイル",
        "pdf" => "PDF",
        _ => "バイナリ",
    }
}

/// ファイルを読んでプレビューを作る。
/// - 開けない・読めない → Error(エラーの文字列)
/// - 大きさ 0 → Empty
/// - 先頭 MAX_BYTES だけ読む。is_binary なら Binary { size: ファイル全体の大きさ, kind: binary_kind(path) }
/// - 文字として読む（UTF-8 でない所は String::from_utf8_lossy で置き換える）。MAX_BYTES で切ったときは、
///   途中で切れた最後の行を捨てる。
/// - 先頭 max_lines 行だけを色分けする。max_lines 行より多い、または MAX_BYTES で切ったら truncated = true。
#[cfg(test)]
pub fn load_preview(path: &Path, max_lines: usize, hl: &Highlighter) -> Preview {
    load_preview_with(path, max_lines, &mut |text, path| hl.highlight(text, path))
}

/// 色分けを頼む先（テキスト, パス）→（行, 言語の名前）。
type HighlightFn<'a> = dyn FnMut(&str, &Path) -> (Vec<Line<'static>>, Option<String>) + 'a;

/// load_preview の中身。色分けは `highlight` に頼む（色分けが要るテキストのときだけ呼ぶ）。
fn load_preview_with(
    path: &Path,
    max_lines: usize,
    highlight: &mut HighlightFn,
) -> Preview {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => return Preview::Error(e.to_string()),
    };
    let total_size = match file.metadata() {
        // 名前付きパイプなど、ふつうのファイルでない物は読まない（読むと止まることがある）。
        Ok(m) if !m.is_file() => return Preview::Binary { size: 0, kind: "特殊ファイル" },
        Ok(m) => m.len(),
        Err(e) => return Preview::Error(e.to_string()),
    };

    if total_size > 0 && is_image(path)
        && let Some(p) = load_image(path, total_size)
    {
        return p;
    }
    if total_size > 0 && crate::archive::format_of(path).is_some() {
        return match crate::archive::list(path, ARCHIVE_ENTRIES) {
            Ok((entries, more)) => Preview::Archive { entries, more },
            Err(e) => Preview::Error(e),
        };
    }

    let mut buf = Vec::new();
    if let Err(e) = file.take((MAX_BYTES + 1) as u64).read_to_end(&mut buf) {
        return Preview::Error(e.to_string());
    }
    if buf.is_empty() {
        return Preview::Empty;
    }

    let bytes_truncated = buf.len() > MAX_BYTES;
    if bytes_truncated {
        buf.truncate(MAX_BYTES);
    }

    if is_binary(&buf) {
        return Preview::Binary {
            size: total_size,
            kind: binary_kind(path),
        };
    }

    let slice = if bytes_truncated {
        match buf.iter().rposition(|&b| b == b'\n') {
            Some(pos) => &buf[..=pos],
            // 改行のない大きなファイルは、読んだ分をそのまま出す。
            None => &buf[..],
        }
    } else {
        &buf[..]
    };

    let text = String::from_utf8_lossy(slice);

    let mut end_byte = 0;
    let mut lines_truncated = false;
    for (line_count, line) in LinesWithEndings::from(text.as_ref()).enumerate() {
        if line_count == max_lines {
            lines_truncated = true;
            break;
        }
        end_byte += line.len();
    }

    let head = &text[..end_byte];
    let (lines, language) = highlight(head, path);
    Preview::Text {
        lines,
        truncated: bytes_truncated || lines_truncated,
        language,
    }
}

/// プレビュー係。裏のスレッドを 1 本持つ。
pub struct PreviewWorker {
    tx: Sender<PathBuf>,
    pub rx: Receiver<(PathBuf, Preview)>,
}

/// 色分けの道具を、この時間だけ頼みが来なければ捨てる。言語ごとにコンパイルした正規表現が
/// 溜まって数十 MB になり、持っている限り減らないため。
const HIGHLIGHTER_IDLE: Duration = Duration::from_secs(30);

impl PreviewWorker {
    /// スレッドを起こす。Highlighter はスレッドの中で、頼みが来たときに作る。
    /// 頼みがたまっていたら最後のものだけを処理する（try_recv で読み捨てる）。
    /// 結果は (頼まれたパス, load_preview(path, MAX_LINES, &hl)) を送る。送れなくなったら終わる。
    /// HIGHLIGHTER_IDLE のあいだ頼みが来なければ Highlighter を捨て、メモリを OS に返す。
    pub fn new() -> Self {
        Self::with_idle(HIGHLIGHTER_IDLE, crate::sysinfo::release_memory)
    }

    /// new の中身。idle と、捨てたときに呼ぶもの（試験で数えるため）を選べる。
    fn with_idle(idle: Duration, on_drop: impl FnMut() + Send + 'static) -> Self {
        let (req_tx, req_rx) = crossbeam_channel::unbounded::<PathBuf>();
        let (res_tx, res_rx) = crossbeam_channel::unbounded::<(PathBuf, Preview)>();
        thread::spawn(move || worker_loop(req_rx, res_tx, idle, on_drop));
        Self {
            tx: req_tx,
            rx: res_rx,
        }
    }

    pub fn request(&self, path: PathBuf) {
        let _ = self.tx.send(path);
    }
}

/// プレビュー係のスレッドの中身。色分けの道具は、色分けが要るテキストのときだけ作る。
/// 最後に色分けしてから `idle` のあいだ使わなければ捨てる（画像などを見ている間も数える）。
fn worker_loop(
    req_rx: Receiver<PathBuf>,
    res_tx: Sender<(PathBuf, Preview)>,
    idle: Duration,
    mut on_drop: impl FnMut(),
) {
    let mut hl: Option<Highlighter> = None;
    let mut last_used = std::time::Instant::now();
    loop {
        let got = if hl.is_some() {
            let left = idle.saturating_sub(last_used.elapsed());
            req_rx.recv_timeout(left).map_err(|e| e.is_disconnected())
        } else {
            req_rx.recv().map_err(|_| true)
        };
        let mut path = match got {
            Ok(p) => p,
            Err(true) => return,
            Err(false) => {
                hl = None;
                on_drop();
                continue;
            }
        };
        while let Ok(newer) = req_rx.try_recv() {
            path = newer;
        }
        // 画像などを見ている間に時間が過ぎていたら、ここで捨てる。
        if hl.is_some() && last_used.elapsed() >= idle {
            hl = None;
            on_drop();
        }
        let preview = load_preview_with(&path, MAX_LINES, &mut |text, p| {
            last_used = std::time::Instant::now();
            hl.get_or_insert_with(Highlighter::new).highlight(text, p)
        });
        if res_tx.send((path, preview)).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::{Color, Modifier};
    use std::io::Write;
    use std::time::Duration;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kozues-preview-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn text_of(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn images_and_archives() {
        let d = tmpdir("img");
        let png = d.join("a.PNG");
        image::RgbImage::from_fn(40, 20, |x, _| image::Rgb([x as u8 * 6, 0, 0])).save_with_format(&png, image::ImageFormat::Png).unwrap();
        let hl = Highlighter::new();
        match load_preview(&png, 10, &hl) {
            Preview::Image { width, height, image } => {
                assert_eq!((width, height), (40, 20));
                assert_eq!((image.width(), image.height()), (40, 20));
            }
            _ => panic!("画像として読めていない"),
        }
        // 拡張子は画像でも、中身が画像でなければふつうに読む。
        let fake = d.join("fake.jpg");
        std::fs::write(&fake, "not an image").unwrap();
        assert!(matches!(load_preview(&fake, 10, &hl), Preview::Text { .. }));
        assert!(is_image(Path::new("x.webp")) && !is_image(Path::new("x.svg")));

        // 圧縮ファイルは中身の一覧。
        let src = d.join("in");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("f.txt"), "x").unwrap();
        let tgz = d.join("p.tar.gz");
        let _ = std::fs::remove_file(&tgz);
        crate::archive::compress(&[src], &tgz).unwrap();
        match load_preview(&tgz, 10, &hl) {
            Preview::Archive { entries, more, .. } => {
                assert!(!more);
                assert!(entries.iter().any(|e| e.name == "in/f.txt"));
            }
            _ => panic!("圧縮ファイルの中身が出ていない"),
        }
        let bad = d.join("bad.zip");
        std::fs::write(&bad, "nope").unwrap();
        assert!(matches!(load_preview(&bad, 10, &hl), Preview::Error(_)));
    }

    #[test]
    fn binary_detection() {
        assert!(!is_binary(b"hello\nworld\n"));
        assert!(is_binary(b"ab\0cd"));
        assert!(!is_binary("日本語".as_bytes()));
        let mut big = vec![b'a'; 9000];
        big[8500] = 0;
        assert!(!is_binary(&big), "8000 バイトより後の NUL は見ない");
    }

    #[test]
    fn kinds() {
        assert_eq!(binary_kind(Path::new("a/b.PNG")), "画像");
        assert_eq!(binary_kind(Path::new("x.tar.gz")), "圧縮ファイル");
        assert_eq!(binary_kind(Path::new("song.flac")), "音声");
        assert_eq!(binary_kind(Path::new("movie.mkv")), "動画");
        assert_eq!(binary_kind(Path::new("doc.pdf")), "PDF");
        assert_eq!(binary_kind(Path::new("prog")), "バイナリ");
    }

    #[test]
    fn highlight_rust() {
        let hl = Highlighter::new();
        let src = "fn main() {\n\tlet x = 1;\n}\n";
        let (lines, lang) = hl.highlight(src, Path::new("main.rs"));
        assert_eq!(lang.as_deref(), Some("Rust"));
        assert_eq!(lines.len(), 3);
        assert_eq!(text_of(&lines[0]), "fn main() {");
        assert_eq!(text_of(&lines[1]), "    let x = 1;");
        // 色が付いている（1 行目は複数の Span に分かれ、Rgb の前景色を持つ）。
        assert!(lines[0].spans.len() > 1);
        assert!(lines[0].spans.iter().all(|s| matches!(s.style.fg, Some(Color::Rgb(..)))));
        assert!(lines[0].spans.iter().all(|s| s.style.bg.is_none()));
        let _ = Modifier::BOLD;
    }

    #[test]
    fn highlight_by_first_line_and_plain() {
        let hl = Highlighter::new();
        let (_, lang) = hl.highlight("#!/bin/sh\necho hi\n", Path::new("script"));
        assert!(lang.is_some(), "1 行目の #! で言語が決まる");
        let (lines, lang) = hl.highlight("just text\r\nmore", Path::new("notes.unknownext"));
        assert_eq!(lang, None);
        assert_eq!(lines.len(), 2);
        assert_eq!(text_of(&lines[0]), "just text");
        assert_eq!(lines[0].spans.len(), 1);
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Rgb(192, 198, 216)));
    }

    #[test]
    fn load_cases() {
        let d = tmpdir("load");
        let hl = Highlighter::new();

        let empty = d.join("empty.txt");
        std::fs::File::create(&empty).unwrap();
        assert!(matches!(load_preview(&empty, 10, &hl), Preview::Empty));

        let bin = d.join("pic.png");
        std::fs::write(&bin, [0x89u8, b'P', b'N', b'G', 0, 0, 1, 2]).unwrap();
        match load_preview(&bin, 10, &hl) {
            Preview::Binary { size, kind } => {
                assert_eq!(size, 8);
                assert_eq!(kind, "画像");
            }
            _ => panic!("binary expected"),
        }

        let txt = d.join("many.txt");
        let mut f = std::fs::File::create(&txt).unwrap();
        for i in 0..30 {
            writeln!(f, "line {i}").unwrap();
        }
        drop(f);
        match load_preview(&txt, 10, &hl) {
            Preview::Text { lines, truncated, .. } => {
                assert_eq!(lines.len(), 10);
                assert!(truncated);
                assert_eq!(text_of(&lines[9]), "line 9");
            }
            _ => panic!("text expected"),
        }
        match load_preview(&txt, 100, &hl) {
            Preview::Text { lines, truncated, .. } => {
                assert_eq!(lines.len(), 30);
                assert!(!truncated);
            }
            _ => panic!("text expected"),
        }

        let big = d.join("big.txt");
        let line = "x".repeat(99) + "\n";
        std::fs::write(&big, line.repeat(MAX_BYTES / 100 + 50)).unwrap();
        match load_preview(&big, usize::MAX, &hl) {
            Preview::Text { lines, truncated, .. } => {
                assert!(truncated);
                assert!(lines.iter().all(|l| text_of(l).len() == 99), "途中で切れた行は捨てる");
            }
            _ => panic!("text expected"),
        }

        assert!(matches!(load_preview(&d.join("nope"), 10, &hl), Preview::Error(_)));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn worker_roundtrip() {
        let d = tmpdir("worker");
        let p = d.join("a.md");
        std::fs::write(&p, "# title\n").unwrap();
        let w = PreviewWorker::new();
        w.request(p.clone());
        let (got, pv) = w.rx.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(got, p);
        assert!(matches!(pv, Preview::Text { .. }));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn worker_drops_highlighter_when_idle() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let d = tmpdir("idle");
        let p = d.join("a.rs");
        std::fs::write(&p, "fn main() {}\n").unwrap();
        let drops = Arc::new(AtomicUsize::new(0));
        let c = drops.clone();
        let w = PreviewWorker::with_idle(Duration::from_millis(100), move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        // 色分けの要らない物だけなら作らないので、捨てることもない。
        let bin = d.join("b.bin");
        std::fs::write(&bin, [0u8, 1, 2, 0, 0]).unwrap();
        w.request(bin.clone());
        assert!(matches!(w.rx.recv_timeout(Duration::from_secs(20)).unwrap().1, Preview::Binary { .. }));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        w.request(p.clone());
        assert!(matches!(w.rx.recv_timeout(Duration::from_secs(20)).unwrap().1, Preview::Text { .. }));
        std::thread::sleep(Duration::from_millis(500));
        // 捨てるのは 1 回だけ（捨てたあとは、次の頼みまで待つ）。
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        // 捨てたあとも、作り直して色分けできる。
        w.request(p.clone());
        let (got, pv) = w.rx.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(got, p);
        match pv {
            Preview::Text { language, .. } => assert_eq!(language.as_deref(), Some("Rust")),
            _ => panic!("text expected"),
        }
        std::fs::remove_dir_all(&d).ok();
    }
}
