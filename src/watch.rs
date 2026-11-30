//! 自動更新。開いているフォルダを見張り、中が変わったらそのフォルダを知らせる。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crossbeam_channel::{bounded, Receiver};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// 変わってから、まとめて知らせるまでの待ち時間（続けて変わるときに読み直しすぎないように）。
const SETTLE: Duration = Duration::from_millis(150);

pub struct DirWatcher {
    watcher: Option<RecommendedWatcher>,
    rx: Receiver<notify::Result<notify::Event>>,
    watched: HashSet<PathBuf>,
    changed: HashSet<PathBuf>,
    first_change: Option<Instant>,
    overflow: Arc<AtomicBool>,
}

impl DirWatcher {
    pub fn new() -> Self {
        // 知らせは数に上限を付けて溜める（シェルを開いている間などに、際限なく増えないように）。
        // あふれたら、そのことだけを覚えて、開いているフォルダを全て読み直す。
        let (tx, rx) = bounded(4096);
        let overflow = Arc::new(AtomicBool::new(false));
        let over = overflow.clone();
        // 見張りが使えない環境では、自動更新なしで動く。
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            // 読んだだけ（Access）は数えない。読み直しで、また知らせが来て繰り返すのを防ぐ。
            if let Ok(ev) = &res
                && matches!(ev.kind, EventKind::Access(_))
            {
                return;
            }
            if tx.try_send(res).is_err() {
                over.store(true, Ordering::Relaxed);
            }
        })
        .ok();
        DirWatcher { watcher, rx, watched: HashSet::new(), changed: HashSet::new(), first_change: None, overflow }
    }

    /// 見張るフォルダを `want` に合わせる。
    pub fn sync(&mut self, want: &HashSet<PathBuf>) {
        let Some(w) = self.watcher.as_mut() else { return };
        let gone: Vec<PathBuf> = self.watched.difference(want).cloned().collect();
        for p in gone {
            let _ = w.unwatch(&p);
            self.watched.remove(&p);
        }
        for p in want {
            if !self.watched.contains(p) && w.watch(p, RecursiveMode::NonRecursive).is_ok() {
                self.watched.insert(p.clone());
            }
        }
    }

    /// 中が変わったフォルダ（落ち着いてから、まとめて返す）。
    pub fn take_changed(&mut self) -> Vec<PathBuf> {
        while let Ok(res) = self.rx.try_recv() {
            let Ok(ev) = res else { continue };
            // 読んだだけ（Access）は数えない。読み直しで、また知らせが来て繰り返すのを防ぐ。
            if matches!(ev.kind, EventKind::Access(_)) {
                continue;
            }
            for p in ev.paths {
                // 見張っているフォルダ自身と、その親（見張っているフォルダが消えた・名前が変わったとき）。
                let parent = parent_of(&p);
                for dir in [p, parent] {
                    if self.watched.contains(&dir) {
                        self.changed.insert(dir);
                        self.first_change.get_or_insert_with(Instant::now);
                    }
                }
            }
        }
        if self.overflow.swap(false, Ordering::Relaxed) {
            self.changed.extend(self.watched.iter().cloned());
            self.first_change.get_or_insert_with(Instant::now);
        }
        match self.first_change {
            Some(t) if t.elapsed() >= SETTLE => {
                self.first_change = None;
                self.changed.drain().collect()
            }
            _ => Vec::new(),
        }
    }
}

fn parent_of(p: &Path) -> PathBuf {
    p.parent().map(Path::to_path_buf).unwrap_or_else(|| p.to_path_buf())
}
