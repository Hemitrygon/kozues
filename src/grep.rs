//! ファイルの中身で探す。今いるフォルダから下のテキストファイルを裏のスレッドで読み、
//! 入力した文字を含む行を集める（大文字が入っていなければ、大文字・小文字を区別しない）。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ignore::{WalkBuilder, WalkState};

/// 読むファイルの大きさの上限。
const MAX_FILE: u64 = 4 * 1024 * 1024;
/// 集める件数の上限（全体・1 つのファイル）。
pub const MAX_HITS: usize = 5000;
const MAX_PER_FILE: usize = 100;
/// 行の文字の上限（長い行は、一致した所のまわりだけ残す）。
const MAX_LINE_CHARS: usize = 200;

/// 見つかった 1 行。
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// 探し始めた場所からの相対パス（表示用）。
    pub rel: String,
    /// 同じ相対パス（UTF-8 でない名前でも開けるよう、元の形で）。
    pub path: PathBuf,
    /// 行の番号（1 から）。
    pub line: usize,
    /// 行の文字（前後の空白を除き、長ければ切り詰めた物）。
    pub text: String,
    /// `text` の中で一致した所（文字の番号の範囲。小さい順）。
    pub ranges: Vec<(usize, usize)>,
}

pub struct ContentSearch {
    pub base: PathBuf,
    pub query: String,
    /// 隠しファイルと、.gitignore などで除外されたものも探すか。
    pub all: bool,
    pub selected: usize,
    pub offset: usize,
    hits: Arc<Mutex<Vec<Hit>>>,
    cancel: Arc<AtomicBool>,
    scanning: Arc<AtomicBool>,
    files: Arc<AtomicU64>,
}

impl ContentSearch {
    pub fn new(base: PathBuf, all: bool) -> Self {
        ContentSearch {
            base,
            query: String::new(),
            all,
            selected: 0,
            offset: 0,
            hits: Arc::new(Mutex::new(Vec::new())),
            cancel: Arc::new(AtomicBool::new(false)),
            scanning: Arc::new(AtomicBool::new(false)),
            files: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 入力が変わった：前の探しを止めて、初めから探し直す。
    pub fn set_query(&mut self, q: String) {
        self.query = q;
        self.restart();
    }

    pub fn toggle_all(&mut self) {
        self.all = !self.all;
        self.restart();
    }

    fn restart(&mut self) {
        self.selected = 0;
        self.offset = 0;
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.hits = Arc::new(Mutex::new(Vec::new()));
        self.files = Arc::new(AtomicU64::new(0));
        self.scanning = Arc::new(AtomicBool::new(false));
        if self.query.is_empty() {
            return;
        }
        self.scanning.store(true, Ordering::Relaxed);
        let (base, all, query) = (self.base.clone(), self.all, self.query.clone());
        let (cancel, scanning, hits, files) = (self.cancel.clone(), self.scanning.clone(), self.hits.clone(), self.files.clone());
        thread::spawn(move || {
            let needle = Needle::new(&query);
            WalkBuilder::new(&base)
                .hidden(!all)
                .ignore(!all)
                .git_ignore(!all)
                .git_global(!all)
                .git_exclude(!all)
                .parents(!all)
                .follow_links(false)
                .build_parallel()
                .run(|| {
                    let (base, cancel, hits, files, needle) = (base.clone(), cancel.clone(), hits.clone(), files.clone(), needle.clone());
                    Box::new(move |res| {
                        if cancel.load(Ordering::Relaxed) {
                            return WalkState::Quit;
                        }
                        let Ok(entry) = res else { return WalkState::Continue };
                        if !entry.file_type().is_some_and(|t| t.is_file()) {
                            return WalkState::Continue;
                        }
                        files.fetch_add(1, Ordering::Relaxed);
                        let found = search_file(entry.path(), &needle, &cancel);
                        if found.is_empty() {
                            return WalkState::Continue;
                        }
                        let rel_path = entry.path().strip_prefix(&base).unwrap_or(entry.path()).to_path_buf();
                        let rel = rel_path.to_string_lossy().into_owned();
                        let mut h = hits.lock().unwrap_or_else(|e| e.into_inner());
                        for (line, text, ranges) in found {
                            if h.len() >= MAX_HITS {
                                return WalkState::Quit;
                            }
                            h.push(Hit { rel: rel.clone(), path: rel_path.clone(), line, text, ranges });
                        }
                        WalkState::Continue
                    })
                });
            scanning.store(false, Ordering::Release);
        });
    }

    /// 探している途中か。
    pub fn scanning(&self) -> bool {
        self.scanning.load(Ordering::Acquire)
    }

    /// 読んだファイルの数。
    pub fn files(&self) -> u64 {
        self.files.load(Ordering::Relaxed)
    }

    /// 見つかった数。
    pub fn count(&self) -> usize {
        self.hits.lock().map(|h| h.len()).unwrap_or(0)
    }

    /// `start` から `n` 件の写し。
    pub fn slice(&self, start: usize, n: usize) -> Vec<Hit> {
        let h = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        h.iter().skip(start).take(n).cloned().collect()
    }

    pub fn selected_hit(&self) -> Option<(PathBuf, usize)> {
        self.slice(self.selected, 1).into_iter().next().map(|h| (self.base.join(&h.path), h.line))
    }

    pub fn move_selection(&mut self, d: isize) {
        let n = self.count();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + d).clamp(0, n as isize - 1) as usize;
    }

    /// 選んだ行が見えるよう、表示の始まりを動かす。
    pub fn scroll_into_view(&mut self, height: usize) {
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if height > 0 && self.selected >= self.offset + height {
            self.offset = self.selected + 1 - height;
        }
    }
}

impl Drop for ContentSearch {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// 探す文字（大文字が入っていなければ、小文字にそろえて比べる）。
#[derive(Clone)]
struct Needle {
    text: String,
    chars: Vec<char>,
    fold: bool,
}

impl Needle {
    fn new(q: &str) -> Self {
        let fold = !q.chars().any(char::is_uppercase);
        let text = if fold { q.to_lowercase() } else { q.to_string() };
        Needle { chars: text.chars().collect(), text, fold }
    }

    /// 速い下調べ：`line` に含まれそうか（含まれる物は必ず true）。
    fn maybe_in(&self, line: &str) -> bool {
        if !self.fold {
            return line.contains(&self.text);
        }
        if self.text.is_ascii() {
            let (h, n) = (line.as_bytes(), self.text.as_bytes());
            return h.len() >= n.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
        }
        true
    }

    /// `line` の中で一致した所（文字の番号の範囲）。
    fn find(&self, line: &str) -> Vec<(usize, usize)> {
        if self.text.is_empty() || !self.maybe_in(line) {
            return Vec::new();
        }
        let chars: Vec<char> = line.chars().collect();
        let hay: Vec<char> = if self.fold {
            // 小文字にすると文字の数が変わる物（İ など）があるので、1 文字ずつ、変わらない物だけ小文字にする。
            chars.iter().map(|&c| {
                let mut l = c.to_lowercase();
                match (l.next(), l.next()) {
                    (Some(x), None) => x,
                    _ => c,
                }
            }).collect()
        } else {
            chars
        };
        let needle = &self.chars;
        let mut out = Vec::new();
        let mut i = 0;
        while i + needle.len() <= hay.len() {
            if hay[i..i + needle.len()] == needle[..] {
                out.push((i, i + needle.len()));
                i += needle.len();
            } else {
                i += 1;
            }
        }
        out
    }
}

/// 1 つのファイルの中の、一致した行（行の番号, 文字, 一致した所）。読めない・大きすぎる・文字でない物は空。
/// 1 行の結果（行の番号, 文字, 一致した所）。
type LineHit = (usize, String, Vec<(usize, usize)>);

fn search_file(path: &Path, needle: &Needle, cancel: &AtomicBool) -> Vec<LineHit> {
    let Ok(f) = std::fs::File::open(path) else { return Vec::new() };
    if f.metadata().map_or(true, |m| !m.is_file() || m.len() > MAX_FILE) {
        return Vec::new();
    }
    // 先頭だけ読んで、文字でなければ残りは読まない。
    let mut f = f.take(MAX_FILE);
    let mut buf = Vec::new();
    if (&mut f).take(8192).read_to_end(&mut buf).is_err() || crate::preview::is_binary(&buf) {
        return Vec::new();
    }
    if cancel.load(Ordering::Relaxed) || f.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        // 入力が変わった・閉じたら、大きなファイルの途中でもやめる。
        if i % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let ranges = needle.find(line);
        if ranges.is_empty() {
            continue;
        }
        let (t, r) = trim_line(line, &ranges);
        out.push((i + 1, t, r));
        if out.len() >= MAX_PER_FILE {
            break;
        }
    }
    out
}

/// 行の前の空白を除き、長ければ最初の一致の少し前から MAX_LINE_CHARS 文字だけ残す（範囲もずらす）。
fn trim_line(line: &str, ranges: &[(usize, usize)]) -> (String, Vec<(usize, usize)>) {
    let chars: Vec<char> = line.chars().collect();
    let first = ranges.first().map_or(0, |r| r.0);
    // 先頭の空白は除くが、一致した所（空白を探したときなど）は削らない。
    let lead = chars.iter().take_while(|c| c.is_whitespace()).count().min(first);
    let start = if chars.len() - lead > MAX_LINE_CHARS { first.saturating_sub(20).max(lead) } else { lead };
    let end = (start + MAX_LINE_CHARS).min(chars.len());
    let text: String = chars[start..end].iter().map(|&c| if c.is_control() { ' ' } else { c }).collect();
    let text = text.trim_end().to_string();
    let len = text.chars().count();
    let r = ranges
        .iter()
        .filter(|(a, _)| *a >= start && *a < start + len)
        .map(|&(a, b)| (a - start, (b - start).min(len)))
        .collect();
    (text, r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn needle() {
        let n = Needle::new("foo");
        assert_eq!(n.find("a FOO foo"), vec![(2, 5), (6, 9)]);
        let n = Needle::new("Foo");
        assert_eq!(n.find("a FOO foo Foo"), vec![(10, 13)]);
        let n = Needle::new("日本");
        assert_eq!(n.find("にほん日本語"), vec![(3, 5)]);
        assert_eq!(Needle::new("aa").find("aaa"), vec![(0, 2)]);
    }

    #[test]
    fn trimming() {
        let (t, r) = trim_line("    let x = foo;", &[(12, 15)]);
        assert_eq!(t, "let x = foo;");
        assert_eq!(r, vec![(8, 11)]);
        let long = format!("{}needle{}", "a".repeat(500), "b".repeat(500));
        let (t, r) = trim_line(&long, &[(500, 506)]);
        assert_eq!(t.chars().count(), MAX_LINE_CHARS);
        assert_eq!(r, vec![(20, 26)]);
        assert_eq!(&t[20..26], "needle");
        // 空白を探したときは、先頭の空白を削らない。
        let (t, r) = trim_line("   x", &[(0, 3)]);
        assert_eq!((t.as_str(), r), ("   x", vec![(0, 3)]));
    }

    #[test]
    fn finds_in_files() {
        let d = std::env::temp_dir().join(format!("kozues-grep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.txt"), "one\nHello world\nthree hello\n").unwrap();
        std::fs::write(d.join("sub/b.md"), "nothing\n").unwrap();
        std::fs::write(d.join("bin.dat"), b"hello\0\0\0").unwrap();
        std::fs::write(d.join(".hidden"), "hello\n").unwrap();
        let mut s = ContentSearch::new(d.clone(), false);
        s.set_query("hello".into());
        let t = Instant::now();
        while s.scanning() && t.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
        let mut hits = s.slice(0, 100);
        hits.sort_by_key(|h| (h.rel.clone(), h.line));
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert_eq!((hits[0].rel.as_str(), hits[0].line, hits[0].text.as_str()), ("a.txt", 2, "Hello world"));
        assert_eq!(hits[0].ranges, vec![(0, 5)]);
        assert_eq!(hits[1].line, 3);
        // 隠しファイルも探す。
        s.toggle_all();
        let t = Instant::now();
        while s.scanning() && t.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(s.count(), 3);
        let _ = std::fs::remove_dir_all(&d);
    }
}
