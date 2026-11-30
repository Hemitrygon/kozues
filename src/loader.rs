//! ディレクトリの読み込み係。裏のスレッドでまとめて読み、結果を送り返す。

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::SystemTime;

use crossbeam_channel::{unbounded, Receiver, Sender};

use crate::tree::{Kind, NodeId};

/// 読み込みの頼み。`generation` はノードの世代（古い結果を見分ける）。
pub struct Request {
    pub id: NodeId,
    pub generation: u64,
    pub seq: u64,
    pub path: PathBuf,
}

pub struct Listing {
    pub id: NodeId,
    pub generation: u64,
    pub seq: u64,
    pub result: Result<Vec<Entry>, String>,
}

/// ディレクトリの中の 1 項目。
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    pub exec: bool,
    /// 種類と権限のビット（st_mode）。リンクは行き先のもの。
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

/// 権限がなくて読めなかったときの文（root 権限で開くかを聞く目印にもする）。
pub const NO_PERMISSION: &str = "権限がありません";

pub struct Loader {
    tx: Sender<Request>,
    pub rx: Receiver<Listing>,
}

impl Loader {
    pub fn new(workers: usize) -> Self {
        let (req_tx, req_rx) = unbounded::<Request>();
        let (res_tx, res_rx) = unbounded::<Listing>();
        for _ in 0..workers {
            let req_rx = req_rx.clone();
            let res_tx = res_tx.clone();
            thread::spawn(move || {
                for req in req_rx {
                    let result = read_dir(&req.path);
                    let sent = res_tx.send(Listing {
                        id: req.id,
                        generation: req.generation,
                        seq: req.seq,
                        result,
                    });
                    if sent.is_err() {
                        break;
                    }
                }
            });
        }
        Loader {
            tx: req_tx,
            rx: res_rx,
        }
    }

    pub fn request(&self, id: NodeId, generation: u64, seq: u64, path: PathBuf) {
        let _ = self.tx.send(Request {
            id,
            generation,
            seq,
            path,
        });
    }
}

fn read_dir(path: &Path) -> Result<Vec<Entry>, String> {
    let rd = fs::read_dir(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => NO_PERMISSION.to_string(),
        _ => e.to_string(),
    })?;
    let mut out = Vec::new();
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        out.push(entry_for(&item.path(), name));
    }
    Ok(out)
}

/// 1 つのパスの情報を集める。読めない所は既定の値にする。
pub fn entry_for(path: &Path, name: String) -> Entry {
    let lmeta = fs::symlink_metadata(path).ok();
    let (kind, meta) = match &lmeta {
        Some(m) if m.file_type().is_symlink() => {
            let target = fs::metadata(path).ok();
            let to_dir = target.as_ref().is_some_and(|t| t.is_dir());
            (Kind::Symlink { to_dir }, target.or(lmeta.clone()))
        }
        Some(m) if m.is_dir() => (Kind::Dir, lmeta.clone()),
        Some(m) if m.is_file() => (Kind::File, lmeta.clone()),
        Some(_) => (Kind::Other, lmeta.clone()),
        None => (Kind::Other, None),
    };
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let modified = meta.as_ref().and_then(|m| m.modified().ok());
    let exec = kind == Kind::File
        && meta
            .as_ref()
            .is_some_and(|m| m.permissions().mode() & 0o111 != 0);
    Entry {
        hidden: name.starts_with('.'),
        name,
        path: path.to_path_buf(),
        kind,
        size,
        modified,
        exec,
        mode: meta.as_ref().map(|m| m.mode()).unwrap_or(0),
        uid: meta.as_ref().map(|m| m.uid()).unwrap_or(0),
        gid: meta.as_ref().map(|m| m.gid()).unwrap_or(0),
    }
}

/// 数える頼みと結果（ノードの番号, 世代, 数。読めなければ None）。
pub type CountResult = (NodeId, u64, Option<usize>);

/// まだ読み込んでいないフォルダの、中の項目の数だけを裏で数える係（右の欄の空白をなくすため）。
/// 数えるだけなので、1 件ずつの情報（stat）は取らない。
pub struct Counter {
    tx: Sender<(NodeId, u64, PathBuf)>,
    pub rx: Receiver<CountResult>,
}

impl Counter {
    pub fn new(workers: usize) -> Self {
        let (tx, req_rx) = unbounded::<(NodeId, u64, PathBuf)>();
        let (res_tx, rx) = unbounded();
        for _ in 0..workers {
            let req_rx = req_rx.clone();
            let res_tx = res_tx.clone();
            thread::spawn(move || {
                for (id, generation, p) in req_rx {
                    let n = fs::read_dir(&p).ok().map(|rd| rd.count());
                    if res_tx.send((id, generation, n)).is_err() {
                        break;
                    }
                }
            });
        }
        Counter { tx, rx }
    }

    pub fn request(&self, id: NodeId, generation: u64, path: PathBuf) {
        let _ = self.tx.send((id, generation, path));
    }
}
