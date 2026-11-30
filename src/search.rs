//! 下の階層まで探す検索。ファイルの一覧は裏のスレッドで集め（ignore）、
//! 入力した文字とのあいまい一致は nucleo が裏で計算する。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use ignore::{WalkBuilder, WalkState};
use nucleo::pattern::{CaseMatching, Normalization};
use nucleo::{Config, Matcher, Nucleo, Utf32Str};

/// 見つかった 1 件。`rel` は探し始めた場所からの相対パス。
pub struct Hit {
    pub rel: String,
    pub is_dir: bool,
}

/// 画面に出す 1 件（一致した文字の位置つき）。
pub struct Shown {
    pub rel: String,
    pub is_dir: bool,
    /// 一致した文字の位置（文字の番号。小さい順・重なりなし）。
    pub indices: Vec<usize>,
}

pub struct DeepSearch {
    pub base: PathBuf,
    pub query: String,
    /// 隠しファイルと、.gitignore などで除外されたものも探すか。
    pub all: bool,
    /// 選んでいる行（一致した中での番号）。
    pub selected: usize,
    /// 表示の始まり。
    pub offset: usize,
    nucleo: Nucleo<Hit>,
    cancel: Arc<AtomicBool>,
    scanning: Arc<AtomicBool>,
    matcher: Matcher,
}

impl DeepSearch {
    pub fn new(base: PathBuf, all: bool) -> Self {
        let nucleo = Nucleo::new(Config::DEFAULT.match_paths(), Arc::new(|| {}), None, 1);
        let mut s = DeepSearch {
            base,
            query: String::new(),
            all,
            selected: 0,
            offset: 0,
            nucleo,
            cancel: Arc::new(AtomicBool::new(false)),
            scanning: Arc::new(AtomicBool::new(false)),
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
        };
        s.start_walk();
        s
    }

    fn start_walk(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.scanning = Arc::new(AtomicBool::new(true));
        let injector = self.nucleo.injector();
        let base = self.base.clone();
        let all = self.all;
        let cancel = self.cancel.clone();
        let scanning = self.scanning.clone();
        thread::spawn(move || {
            let walker = WalkBuilder::new(&base)
                .hidden(!all)
                .ignore(!all)
                .git_ignore(!all)
                .git_global(!all)
                .git_exclude(!all)
                .parents(!all)
                .follow_links(false)
                .build_parallel();
            let cancel_end = cancel.clone();
            walker.run(|| {
                let injector = injector.clone();
                let base = base.clone();
                let cancel = cancel.clone();
                Box::new(move |res| {
                    if cancel.load(Ordering::Relaxed) {
                        return WalkState::Quit;
                    }
                    if let Ok(entry) = res {
                        if entry.depth() == 0 {
                            return WalkState::Continue;
                        }
                        let rel = rel_string(entry.path(), &base);
                        let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
                        injector.push(Hit { rel, is_dir }, |h, cols| {
                            cols[0] = h.rel.as_str().into();
                        });
                    }
                    WalkState::Continue
                })
            });
            scanning.store(false, Ordering::Relaxed);
            // 検索を閉じた・探し直したあとに集め終わったときは、ここで一覧の持ち分を手放してから
            // メモリを OS に返す（集め係が遅いと、画面の側で返したあとに解放されて残るため）。
            drop(injector);
            if cancel_end.load(Ordering::Relaxed) {
                crate::sysinfo::release_memory();
            }
        });
    }

    /// 入力が変わった。
    pub fn set_query(&mut self, q: String) {
        let append = q.starts_with(&self.query);
        self.nucleo
            .pattern
            .reparse(0, &q, CaseMatching::Smart, Normalization::Smart, append);
        self.query = q;
        self.selected = 0;
        self.offset = 0;
    }

    /// 隠し・除外も探すかを切り替え、探し直す。
    pub fn toggle_all(&mut self) {
        self.all = !self.all;
        // 前の集め係を先に止めてから、一覧を空にする。
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        self.nucleo.restart(true);
        self.selected = 0;
        self.offset = 0;
        self.start_walk();
    }

    /// 裏の計算を進める。画面を描き直す必要があれば true。
    pub fn tick(&mut self) -> bool {
        let status = self.nucleo.tick(10);
        status.changed || status.running || self.is_scanning()
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning.load(Ordering::Relaxed)
    }

    pub fn matched(&self) -> usize {
        self.nucleo.snapshot().matched_item_count() as usize
    }

    pub fn total(&self) -> usize {
        self.nucleo.snapshot().item_count() as usize
    }

    pub fn move_selection(&mut self, delta: isize) {
        let n = self.matched();
        if n == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(n as isize) as usize;
    }

    /// 表示する範囲を決めて、その分の行を返す。
    pub fn visible(&mut self, height: usize) -> Vec<Shown> {
        let n = self.matched();
        if n == 0 || height == 0 {
            return Vec::new();
        }
        self.selected = self.selected.min(n - 1);
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + height {
            self.offset = self.selected + 1 - height;
        }
        self.offset = self.offset.min(n.saturating_sub(height));
        let end = (self.offset + height).min(n);
        let snap = self.nucleo.snapshot();
        let pattern = snap.pattern().column_pattern(0);
        let mut out = Vec::new();
        for item in snap.matched_items(self.offset as u32..end as u32) {
            let mut idx: Vec<u32> = Vec::new();
            let hay = item.matcher_columns[0].slice(..);
            pattern.indices(hay, &mut self.matcher, &mut idx);
            idx.sort_unstable();
            idx.dedup();
            out.push(Shown {
                rel: item.data.rel.clone(),
                is_dir: item.data.is_dir,
                indices: idx.into_iter().map(|i| i as usize).collect(),
            });
        }
        out
    }

    /// 選んでいる結果の、絶対パス。
    pub fn selected_path(&self) -> Option<PathBuf> {
        let snap = self.nucleo.snapshot();
        let item = snap.get_matched_item(self.selected as u32)?;
        Some(self.base.join(&item.data.rel))
    }
}

impl Drop for DeepSearch {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn rel_string(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// 1 つの名前に対する、あいまい一致の点数と一致した文字の位置（フォルダの中の絞り込み用）。
pub struct NameMatcher {
    pattern: nucleo::pattern::Pattern,
    matcher: Matcher,
    buf: Vec<char>,
}

impl NameMatcher {
    pub fn new(query: &str) -> Self {
        NameMatcher {
            pattern: nucleo::pattern::Pattern::parse(query, CaseMatching::Smart, Normalization::Smart),
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
        }
    }

    /// 一致すれば (点数, 一致した文字の位置)。
    pub fn matches(&mut self, name: &str) -> Option<(u32, Vec<usize>)> {
        let hay = Utf32Str::new(name, &mut self.buf);
        let mut idx = Vec::new();
        let score = self.pattern.indices(hay, &mut self.matcher, &mut idx)?;
        idx.sort_unstable();
        idx.dedup();
        Some((score, idx.into_iter().map(|i| i as usize).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn name_matcher() {
        let mut m = NameMatcher::new("mrs");
        let (_, idx) = m.matches("main.rs").unwrap();
        assert_eq!(idx, vec![0, 5, 6]);
        assert!(m.matches("lib.toml").is_none());
        let mut m = NameMatcher::new("");
        assert!(m.matches("anything").is_some());
    }

    #[test]
    fn deep_search_finds_nested() {
        let d = std::env::temp_dir().join(format!("kozues-search-test-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a/b/c")).unwrap();
        std::fs::write(d.join("a/b/c/target_file.txt"), "x").unwrap();
        std::fs::write(d.join("a/other.md"), "x").unwrap();
        std::fs::write(d.join(".hidden_target"), "x").unwrap();
        let mut s = DeepSearch::new(d.clone(), false);
        s.set_query("tgfile".into());
        let start = Instant::now();
        while (s.is_scanning() || s.matched() == 0) && start.elapsed() < Duration::from_secs(5) {
            s.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
        s.tick();
        let shown = s.visible(10);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].rel, "a/b/c/target_file.txt");
        assert_eq!(s.selected_path().unwrap(), d.join("a/b/c/target_file.txt"));

        // 隠しファイルは all にしたときだけ。
        s.set_query("hidden".into());
        for _ in 0..50 {
            s.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(s.matched(), 0);
        s.toggle_all();
        let start = Instant::now();
        while (s.is_scanning() || s.matched() == 0) && start.elapsed() < Duration::from_secs(5) {
            s.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(s.matched(), 1);
        std::fs::remove_dir_all(&d).ok();
    }
}
