//! フォルダの下の全ての階層の大きさを、裏のスレッドで足し合わせる（z・Z）。
//!
//! 頼んだフォルダの子フォルダを 4 本のスレッドで分けて歩き、フォルダごとの合計を
//! 少しずつ送り返す（終わったフォルダから順に）。
//! - 大きさはファイルの長さ（ls と同じ見かけの大きさ）。
//! - リンクはたどらない。別のファイルシステム（/proc など）には入らない。
//! - ハードリンクは 1 回だけ数える。

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use crossbeam_channel::{unbounded, Receiver, Sender};

/// 一度に送る件数。
const BATCH: usize = 256;
const WORKERS: usize = 4;

pub enum SizeEvent {
    /// 合計が出たフォルダ（パス, 合計）。
    Sizes { job: u64, list: Vec<(PathBuf, u64)> },
    /// 終わった。`total` は頼んだフォルダの合計、`errors` は読めなかったフォルダの数。
    Done { job: u64, base: PathBuf, total: u64, errors: u64 },
}

pub struct SizeWorker {
    tx: Sender<(u64, PathBuf)>,
    pub rx: Receiver<SizeEvent>,
    /// 今の頼みの番号。これと違う番号の歩きは途中でやめる。
    current: Arc<AtomicU64>,
    /// 今の頼みで数えたファイルの数（進み具合）。
    scanned: Arc<AtomicU64>,
    next: u64,
}

impl SizeWorker {
    pub fn new() -> Self {
        let (tx, req_rx) = unbounded::<(u64, PathBuf)>();
        let (res_tx, rx) = unbounded();
        let current = Arc::new(AtomicU64::new(0));
        let scanned = Arc::new(AtomicU64::new(0));
        let (cur, sc) = (current.clone(), scanned.clone());
        thread::spawn(move || {
            for (job, base) in req_rx {
                if cur.load(Ordering::Relaxed) != job {
                    continue;
                }
                let ctx = Ctx { job, current: cur.clone(), scanned: sc.clone(), tx: res_tx.clone(), seen: Mutex::new(HashSet::new()), errors: AtomicU64::new(0) };
                let total = total_of(&base, &ctx);
                if cur.load(Ordering::Relaxed) == job {
                    let errors = ctx.errors.load(Ordering::Relaxed);
                    let _ = res_tx.send(SizeEvent::Done { job, base, total, errors });
                }
            }
        });
        SizeWorker { tx, rx, current, scanned, next: 0 }
    }

    /// `base` の計算を頼む（前の頼みはやめる）。頼みの番号を返す。
    pub fn start(&mut self, base: PathBuf) -> u64 {
        self.next += 1;
        self.current.store(self.next, Ordering::Relaxed);
        self.scanned.store(0, Ordering::Relaxed);
        let _ = self.tx.send((self.next, base));
        self.next
    }

    /// 今の頼みで数えたファイルの数。
    pub fn scanned(&self) -> u64 {
        self.scanned.load(Ordering::Relaxed)
    }
}

struct Ctx {
    job: u64,
    current: Arc<AtomicU64>,
    scanned: Arc<AtomicU64>,
    tx: Sender<SizeEvent>,
    /// 2 つ以上のリンクを持つファイル（装置, inode）。1 回だけ数える。
    seen: Mutex<HashSet<(u64, u64)>>,
    errors: AtomicU64,
}

impl Ctx {
    fn cancelled(&self) -> bool {
        self.current.load(Ordering::Relaxed) != self.job
    }

    fn send(&self, list: &mut Vec<(PathBuf, u64)>) {
        if !list.is_empty() && !self.cancelled() {
            let _ = self.tx.send(SizeEvent::Sizes { job: self.job, list: std::mem::take(list) });
        }
    }
}

/// `base` の合計。直下のフォルダを分けて歩き、`base` 自身の合計も送る。
fn total_of(base: &Path, ctx: &Ctx) -> u64 {
    // 起点がリンクなら、行き先のファイルシステムを見る。
    let Ok(meta) = fs::metadata(base) else { return 0 };
    let dev = meta.dev();
    let Ok(rd) = fs::read_dir(base) else {
        ctx.errors.fetch_add(1, Ordering::Relaxed);
        return 0;
    };
    let mut total = 0u64;
    let mut dirs = Vec::new();
    for e in rd.flatten() {
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            if m.dev() == dev {
                dirs.push(e.path());
            }
        } else {
            total += file_size(&m, ctx);
        }
    }
    let queue = Mutex::new(dirs);
    let sum = AtomicU64::new(0);
    thread::scope(|s| {
        for _ in 0..WORKERS {
            s.spawn(|| {
                let mut batch = Vec::new();
                loop {
                    let Some(d) = queue.lock().unwrap().pop() else { break };
                    let t = walk(&d, dev, ctx, &mut batch);
                    sum.fetch_add(t, Ordering::Relaxed);
                    // 直下のフォルダが 1 つ終わるたびに送る（並べ直しに使う）。
                    ctx.send(&mut batch);
                    if ctx.cancelled() {
                        break;
                    }
                }
            });
        }
    });
    total += sum.load(Ordering::Relaxed);
    ctx.send(&mut vec![(base.to_path_buf(), total)]);
    total
}

/// `dir` の下の合計を求め、フォルダごとの合計を `batch` に積む。
fn walk(dir: &Path, dev: u64, ctx: &Ctx, batch: &mut Vec<(PathBuf, u64)>) -> u64 {
    if ctx.cancelled() {
        return 0;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        ctx.errors.fetch_add(1, Ordering::Relaxed);
        return 0;
    };
    let mut total = 0u64;
    for e in rd.flatten() {
        // DirEntry::metadata はリンクをたどらない。
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            if m.dev() == dev {
                total += walk(&e.path(), dev, ctx, batch);
            }
        } else {
            total += file_size(&m, ctx);
        }
    }
    batch.push((dir.to_path_buf(), total));
    if batch.len() >= BATCH {
        ctx.send(batch);
    }
    total
}

fn file_size(m: &fs::Metadata, ctx: &Ctx) -> u64 {
    ctx.scanned.fetch_add(1, Ordering::Relaxed);
    if m.is_symlink() {
        return 0;
    }
    if m.nlink() > 1 && !ctx.seen.lock().unwrap().insert((m.dev(), m.ino())) {
        return 0;
    }
    m.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Duration;

    fn run(base: &Path) -> (HashMap<PathBuf, u64>, u64) {
        let mut w = SizeWorker::new();
        let job = w.start(base.to_path_buf());
        let mut map = HashMap::new();
        loop {
            match w.rx.recv_timeout(Duration::from_secs(10)).expect("終わらない") {
                SizeEvent::Sizes { job: j, list } => {
                    assert_eq!(j, job);
                    map.extend(list);
                }
                SizeEvent::Done { job: j, total, .. } => {
                    assert_eq!(j, job);
                    return (map, total);
                }
            }
        }
    }

    #[test]
    fn totals() {
        let tmp = std::env::temp_dir().join(format!("kozues-dirsize-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("a/b")).unwrap();
        fs::create_dir_all(tmp.join("c")).unwrap();
        fs::write(tmp.join("top.txt"), vec![0u8; 10]).unwrap();
        fs::write(tmp.join("a/x"), vec![0u8; 100]).unwrap();
        fs::write(tmp.join("a/b/y"), vec![0u8; 1000]).unwrap();
        fs::write(tmp.join("c/z"), vec![0u8; 5]).unwrap();
        // ハードリンクは 1 回だけ。リンクは数えない（たどらない）。
        fs::hard_link(tmp.join("c/z"), tmp.join("c/z2")).unwrap();
        std::os::unix::fs::symlink(tmp.join("a"), tmp.join("c/link")).unwrap();

        let (map, total) = run(&tmp);
        assert_eq!(map[&tmp.join("a/b")], 1000);
        assert_eq!(map[&tmp.join("a")], 1100);
        assert_eq!(map[&tmp.join("c")], 5);
        assert_eq!(map[&tmp], 1115);
        assert_eq!(total, 1115);
        let _ = fs::remove_dir_all(&tmp);
    }
}
