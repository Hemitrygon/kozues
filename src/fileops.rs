//! ファイル操作（コピー・移動・ゴミ箱・名前の変更・作成・元に戻す）。裏のスレッドで動く。
//! 完全な削除はしない（消すときはゴミ箱へ送る）。ただし、ファイルシステムをまたぐ移動では、
//! コピーし終えたあとに元を消す（移動とはそういう操作なので）。

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{Receiver, Sender};

/// 頼む操作。
#[derive(Clone, Debug)]
pub enum Op {
    /// `srcs` を `dest_dir` の中へコピーする。
    Copy { srcs: Vec<PathBuf>, dest_dir: PathBuf },
    /// `srcs` を `dest_dir` の中へ移す。
    Move { srcs: Vec<PathBuf>, dest_dir: PathBuf },
    /// ゴミ箱へ送る。
    Trash { paths: Vec<PathBuf> },
    /// 名前を変える（`to` は新しいフルパス）。
    Rename { from: PathBuf, to: PathBuf },
    /// 空のファイルを作る。
    CreateFile { path: PathBuf },
    /// フォルダを作る。
    CreateDir { path: PathBuf },
    /// 前の操作を取り消す。
    Undo(Undo),
    /// ゴミ箱の中の物を、元の場所へ戻す（ゴミ箱の画面から）。
    RestoreItems(Vec<trash::TrashItem>),
    /// ゴミ箱の中の物を、完全に削除する（元に戻せない）。
    PurgeItems(Vec<trash::TrashItem>),
    /// `srcs` を指すシンボリックリンク（リンク先は絶対パス）を `dest_dir` の中に作る。名前がぶつかれば「名前 (2)」。
    Link { srcs: Vec<PathBuf>, dest_dir: PathBuf },
    /// `srcs` を圧縮して `dest` を作る（形式は `dest` の名前で決まる。archive::compress）。
    Compress { srcs: Vec<PathBuf>, dest: PathBuf },
    /// `archive` を `dest_dir` の中の新しいフォルダへ展開する（archive::extract）。
    Extract { archive: PathBuf, dest_dir: PathBuf },
}

/// 取り消し方。
#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    /// できた物をゴミ箱へ送る（コピー・作成の取り消し）。
    TrashCreated { paths: Vec<PathBuf> },
    /// 動かした物を元へ戻す（移動・名前の変更の取り消し）。組は (今の場所, 元の場所)。
    MoveBack { pairs: Vec<(PathBuf, PathBuf)> },
    /// ゴミ箱から元の場所へ戻す（ゴミ箱の取り消し）。`since` は送る直前の時刻。
    Restore { originals: Vec<PathBuf>, since: SystemTime },
}

/// 裏のスレッドから届く知らせ。
#[derive(Debug)]
pub enum Event {
    /// 進み具合（バイト）。`current` は今扱っている物の名前（ファイル名だけ）。
    Progress { done: u64, total: u64, current: String },
    Done(Outcome),
}

/// 操作の結果。
#[derive(Debug, Default)]
pub struct Outcome {
    /// 何をしたか（画面に出す。下の「ラベル」の表を参照）。
    pub label: String,
    /// 新しくできた物・動いた先（カーソルを合わせるのに使う）。最上位の物だけ。
    pub created: Vec<PathBuf>,
    /// 取り消し方。何も起きなかったとき・取り消しの操作そのもののときは None。
    pub undo: Option<Undo>,
    /// 失敗した物ごとのメッセージ（"名前: 理由"。名前はファイル名だけ）。1 つ失敗しても残りは続ける。
    pub errors: Vec<String>,
}

/// ラベル（Outcome.label）。n は「うまくいった数」。
/// - Copy: "コピー: {n} 件"
/// - Move: "移動: {n} 件"
/// - Trash: "ゴミ箱へ: {n} 件"
/// - Rename: "名前を変更: {新しい名前}"
/// - CreateFile / CreateDir: "作成: {名前}"
/// - Undo: "元に戻した"
/// - Link: "リンクを作成: {n} 件"
/// - Compress: "圧縮: {名前}"
/// - Extract: "展開: {できたフォルダの名前}"
pub const _LABELS: () = ();

/// `dir` の中に `name` を置くときの、ぶつからない場所。
/// 空いていれば dir/name。あれば "名前 (2).拡張子"、"(3)"… と空くまで増やす。
/// 拡張子は最後の「.」より後（ただし先頭の「.」は拡張子の区切りにしない）。
/// 例: "a.txt" → "a (2).txt"、"dir" → "dir (2)"、".bashrc" → ".bashrc (2)"、"a.tar.gz" → "a.tar (2).gz"
pub fn unique_dest(dir: &Path, name: &OsStr) -> PathBuf {
    let first = dir.join(name);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let p = Path::new(name);
    let stem = p.file_stem().unwrap_or(name);
    let ext = p.extension();
    for n in 2u64.. {
        let mut candidate_name = OsString::from(stem);
        candidate_name.push(format!(" ({n})"));
        if let Some(ext) = ext {
            candidate_name.push(".");
            candidate_name.push(ext);
        }
        let candidate = dir.join(&candidate_name);
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    unreachable!()
}

/// `inner` が `outer` と同じか、その中にあるか（パスの部品で比べる。canonicalize はしない）。
pub fn is_inside(inner: &Path, outer: &Path) -> bool {
    // リンクや「..」を通して中を指していても見抜けるよう、実際の場所でも比べる。
    if let (Ok(ci), Ok(co)) = (fs::canonicalize(inner), fs::canonicalize(outer))
        && ci.starts_with(&co)
    {
        return true;
    }
    inner.starts_with(outer)
}

const COPY_BUF_SIZE: usize = 1024 * 1024;

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn calc_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    let ft = meta.file_type();
    if ft.is_symlink() {
        return 0;
    }
    if ft.is_file() {
        return meta.len();
    }
    if ft.is_dir() {
        let Ok(entries) = fs::read_dir(path) else {
            return 0;
        };
        let mut sum = 0u64;
        for entry in entries.flatten() {
            sum += calc_size(&entry.path());
        }
        return sum;
    }
    0
}

fn copy_entry(
    src: &Path,
    dst: &Path,
    done: &mut u64,
    total: u64,
    buf: &mut [u8],
    progress: &mut dyn FnMut(u64, u64, &str),
) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(&target, dst)?;
        progress(*done, total, &display_name(src));
        return Ok(());
    }
    if ft.is_dir() {
        fs::create_dir(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            copy_entry(&child_src, &child_dst, done, total, buf, progress)?;
        }
        fs::set_permissions(dst, meta.permissions())?;
        return Ok(());
    }
    if ft.is_file() {
        let mut reader = File::open(src)?;
        // 確かめてから作るまでの間に同じ名前ができても、上書きしない。
        let mut writer = File::create_new(dst)?;
        let name = display_name(src);
        let mut wrote_any = false;
        loop {
            let n = reader.read(buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
            *done += n as u64;
            wrote_any = true;
            progress(*done, total, &name);
        }
        if !wrote_any {
            progress(*done, total, &name);
        }
        writer.set_permissions(meta.permissions())?;
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "コピーできない種類のファイルです",
    ))
}

fn is_cross_device(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::CrossesDevices || e.raw_os_error() == Some(18)
}

fn remove_path(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn move_one(src: &Path, dst: &Path, progress: &mut dyn FnMut(u64, u64, &str)) -> io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if is_cross_device(&e) => {
            let total = calc_size(src);
            let mut done = 0u64;
            let mut buf = vec![0u8; COPY_BUF_SIZE];
            copy_entry(src, dst, &mut done, total, &mut buf, progress)?;
            remove_path(src)?;
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 操作をその場で行う（スレッドは使わない）。`progress(done, total, current)` を、
/// コピー中（ファイルシステムをまたぐ移動のコピーを含む）は、少なくともファイル 1 つごとに、
/// 大きなファイルは 1 MiB ごとに呼ぶ。total は始める前に数えた合計バイト（ファイルの大きさの和）。
///
/// 決まり:
/// - Copy: 各 src を dest_dir/名前 へ（あれば unique_dest）。フォルダは中身ごと（再帰）。
///   シンボリックリンクはリンクのまま作り直す（リンク先はたどらない）。ファイルの権限（mode）も写す。
///   src がフォルダで、dest_dir がその中（または同じ）なら、その src は失敗（理由 "自分の中へはコピーできません"）。
///   created = できた最上位の物。undo = TrashCreated { created }（1 つもできなければ None）。
/// - Move: src の親が dest_dir と同じなら、何もしない（失敗にもしない。数にも入れない）。
///   dest_dir が src の中（または同じ）なら失敗（理由 "自分の中へは移動できません"）。
///   行き先は dest_dir/名前（あれば unique_dest）。まず fs::rename。ファイルシステムをまたぐ
///   エラー（io::ErrorKind::CrossesDevices、または raw_os_error が 18）なら、コピーしてから元を消す。
///   created = 行き先。undo = MoveBack { (行き先, 元の場所) の組 }（1 つも動かなければ None）。
/// - Trash: 直前の SystemTime::now() を since にし、trash::delete_all でゴミ箱へ。
///   失敗したら errors に 1 つ入れる（"ゴミ箱: 理由"）。undo = Restore { originals: paths, since }。
/// - Rename: to が既にあれば失敗（理由 "同じ名前があります"）。fs::rename。
///   created = [to]。undo = MoveBack { [(to, from)] }。
/// - CreateFile: File::create_new（あれば失敗、理由 "同じ名前があります"）。CreateDir: fs::create_dir（同じ）。
///   created = [path]。undo = TrashCreated { [path] }。
/// - Undo(TrashCreated): 今もある物だけを trash::delete_all でゴミ箱へ。
/// - Undo(MoveBack): 各組を 今の場所 → 元の場所 へ（元の場所に既に物があれば、その組は失敗
///   "元の場所に同じ名前があります"）。Move と同じく、ファイルシステムをまたぐならコピーして消す。
/// - Undo(Restore): trash::os_limited::list() から、original_parent.join(name) が originals に入っていて、
///   time_deleted（秒）が since より 2 秒前以降のものを選び、trash::os_limited::restore_all で戻す。
///   見つからなければ errors に "ゴミ箱に見つかりません"。
///   Undo の結果は created = 戻した先（分かる範囲で）、undo = None、label = "元に戻した"。
///
/// エラーの理由は、上に書いた決まった文以外は io::Error などの to_string()。
pub fn run(op: Op, progress: &mut dyn FnMut(u64, u64, &str)) -> Outcome {
    match op {
        Op::Copy { srcs, dest_dir } => {
            let total: u64 = srcs
                .iter()
                .filter(|s| {
                    let is_self_copy = fs::symlink_metadata(s)
                        .map(|m| m.is_dir())
                        .unwrap_or(false)
                        && is_inside(&dest_dir, s);
                    !is_self_copy
                })
                .map(|s| calc_size(s))
                .sum();

            let mut done = 0u64;
            let mut buf = vec![0u8; COPY_BUF_SIZE];
            let mut created = Vec::new();
            let mut errors = Vec::new();

            for src in srcs {
                let Some(name) = src.file_name() else {
                    errors.push(format!("{}: 無効なパスです", display_name(&src)));
                    continue;
                };
                let meta = match fs::symlink_metadata(&src) {
                    Ok(m) => m,
                    Err(e) => {
                        errors.push(format!("{}: {e}", display_name(&src)));
                        continue;
                    }
                };
                if meta.is_dir() && is_inside(&dest_dir, &src) {
                    errors.push(format!("{}: 自分の中へはコピーできません", display_name(&src)));
                    continue;
                }
                let dst = unique_dest(&dest_dir, name);
                match copy_entry(&src, &dst, &mut done, total, &mut buf, progress) {
                    Ok(()) => created.push(dst),
                    Err(e) => errors.push(format!("{}: {e}", display_name(&src))),
                }
            }

            let label = format!("コピー: {} 件", created.len());
            let undo = if created.is_empty() {
                None
            } else {
                Some(Undo::TrashCreated {
                    paths: created.clone(),
                })
            };
            Outcome {
                label,
                created,
                undo,
                errors,
            }
        }

        Op::Move { srcs, dest_dir } => {
            let mut created = Vec::new();
            let mut pairs = Vec::new();
            let mut errors = Vec::new();

            for src in srcs {
                if src.parent() == Some(dest_dir.as_path()) {
                    continue;
                }
                if is_inside(&dest_dir, &src) {
                    errors.push(format!("{}: 自分の中へは移動できません", display_name(&src)));
                    continue;
                }
                let Some(name) = src.file_name() else {
                    errors.push(format!("{}: 無効なパスです", display_name(&src)));
                    continue;
                };
                let dst = unique_dest(&dest_dir, name);
                match move_one(&src, &dst, progress) {
                    Ok(()) => {
                        created.push(dst.clone());
                        pairs.push((dst, src));
                    }
                    Err(e) => errors.push(format!("{}: {e}", display_name(&src))),
                }
            }

            let label = format!("移動: {} 件", created.len());
            let undo = if pairs.is_empty() {
                None
            } else {
                Some(Undo::MoveBack { pairs })
            };
            Outcome {
                label,
                created,
                undo,
                errors,
            }
        }

        Op::Trash { paths } => {
            if paths.is_empty() {
                return Outcome {
                    label: "ゴミ箱へ: 0 件".to_string(),
                    ..Default::default()
                };
            }
            let since = SystemTime::now();
            match trash::delete_all(&paths) {
                Ok(()) => Outcome {
                    label: format!("ゴミ箱へ: {} 件", paths.len()),
                    created: Vec::new(),
                    undo: Some(Undo::Restore {
                        originals: paths,
                        since,
                    }),
                    errors: Vec::new(),
                },
                Err(e) => Outcome {
                    label: "ゴミ箱へ: 0 件".to_string(),
                    created: Vec::new(),
                    undo: None,
                    errors: vec![format!("ゴミ箱: {e}")],
                },
            }
        }

        Op::Rename { from, to } => {
            let new_name = display_name(&to);
            if fs::symlink_metadata(&to).is_ok() {
                return Outcome {
                    errors: vec![format!("{new_name}: 同じ名前があります")],
                    ..Default::default()
                };
            }
            match fs::rename(&from, &to) {
                Ok(()) => Outcome {
                    label: format!("名前を変更: {new_name}"),
                    created: vec![to.clone()],
                    undo: Some(Undo::MoveBack {
                        pairs: vec![(to, from)],
                    }),
                    errors: Vec::new(),
                },
                Err(e) => Outcome {
                    errors: vec![format!("{}: {e}", display_name(&from))],
                    ..Default::default()
                },
            }
        }

        Op::CreateFile { path } => match File::create_new(&path) {
            Ok(_) => Outcome {
                label: format!("作成: {}", display_name(&path)),
                created: vec![path.clone()],
                undo: Some(Undo::TrashCreated { paths: vec![path] }),
                errors: Vec::new(),
            },
            Err(e) => {
                let reason = if e.kind() == io::ErrorKind::AlreadyExists {
                    "同じ名前があります".to_string()
                } else {
                    e.to_string()
                };
                Outcome {
                    errors: vec![format!("{}: {reason}", display_name(&path))],
                    ..Default::default()
                }
            }
        },

        Op::CreateDir { path } => match fs::create_dir(&path) {
            Ok(()) => Outcome {
                label: format!("作成: {}", display_name(&path)),
                created: vec![path.clone()],
                undo: Some(Undo::TrashCreated { paths: vec![path] }),
                errors: Vec::new(),
            },
            Err(e) => {
                let reason = if e.kind() == io::ErrorKind::AlreadyExists {
                    "同じ名前があります".to_string()
                } else {
                    e.to_string()
                };
                Outcome {
                    errors: vec![format!("{}: {reason}", display_name(&path))],
                    ..Default::default()
                }
            }
        },

        Op::Link { srcs, dest_dir } => {
            let mut created = Vec::new();
            let mut errors = Vec::new();
            for src in &srcs {
                let Some(name) = src.file_name() else { continue };
                let dest = unique_dest(&dest_dir, name);
                match std::os::unix::fs::symlink(src, &dest) {
                    Ok(()) => created.push(dest),
                    Err(e) => errors.push(format!("{}: {e}", display_name(src))),
                }
            }
            Outcome {
                label: format!("リンクを作成: {} 件", created.len()),
                undo: (!created.is_empty()).then(|| Undo::TrashCreated { paths: created.clone() }),
                created,
                errors,
            }
        }

        Op::Compress { srcs, dest } => {
            progress(0, 1, &display_name(&dest));
            match crate::archive::compress(&srcs, &dest) {
                Ok(()) => Outcome {
                    label: format!("圧縮: {}", display_name(&dest)),
                    created: vec![dest.clone()],
                    undo: Some(Undo::TrashCreated { paths: vec![dest] }),
                    errors: Vec::new(),
                },
                Err(e) => Outcome { errors: vec![format!("{}: {e}", display_name(&dest))], ..Default::default() },
            }
        }

        Op::Extract { archive, dest_dir } => {
            progress(0, 1, &display_name(&archive));
            match crate::archive::extract(&archive, &dest_dir) {
                Ok(folder) => Outcome {
                    label: format!("展開: {}", display_name(&folder)),
                    created: vec![folder.clone()],
                    undo: Some(Undo::TrashCreated { paths: vec![folder] }),
                    errors: Vec::new(),
                },
                Err(e) => Outcome { errors: vec![format!("{}: {e}", display_name(&archive))], ..Default::default() },
            }
        }

        Op::PurgeItems(items) => {
            let n = items.len();
            match trash::os_limited::purge_all(&items) {
                Ok(()) => Outcome { label: format!("{n} 件を完全に削除しました"), ..Default::default() },
                Err(e) => Outcome { errors: vec![format!("ゴミ箱: {e}")], ..Default::default() },
            }
        }

        Op::RestoreItems(items) => {
            let originals: Vec<PathBuf> = items.iter().map(|it| it.original_parent.join(&it.name)).collect();
            // 元の場所に同じ名前があれば戻さない（上書きしない）。
            if let Some(p) = originals.iter().find(|p| p.symlink_metadata().is_ok()) {
                return Outcome {
                    errors: vec![format!("{}: 元の場所に同じ名前があります", display_name(p))],
                    ..Default::default()
                };
            }
            match trash::os_limited::restore_all(items) {
                Ok(()) => Outcome {
                    label: format!("{} 件戻しました", originals.len()),
                    created: originals.clone(),
                    undo: Some(Undo::TrashCreated { paths: originals }),
                    errors: Vec::new(),
                },
                Err(e) => Outcome { errors: vec![format!("ゴミ箱: {e}")], ..Default::default() },
            }
        }

        Op::Undo(undo) => {
            let mut created = Vec::new();
            let mut errors = Vec::new();

            match undo {
                Undo::TrashCreated { paths } => {
                    let existing: Vec<PathBuf> = paths
                        .into_iter()
                        .filter(|p| fs::symlink_metadata(p).is_ok())
                        .collect();
                    if !existing.is_empty()
                        && let Err(e) = trash::delete_all(&existing) {
                            errors.push(format!("ゴミ箱: {e}"));
                        }
                }

                Undo::MoveBack { pairs } => {
                    for (from, to) in pairs {
                        if fs::symlink_metadata(&to).is_ok() {
                            errors.push(format!(
                                "{}: 元の場所に同じ名前があります",
                                display_name(&to)
                            ));
                            continue;
                        }
                        match move_one(&from, &to, progress) {
                            Ok(()) => created.push(to),
                            Err(e) => errors.push(format!("{}: {e}", display_name(&from))),
                        }
                    }
                }

                Undo::Restore { originals, since } => {
                    let since_secs: i64 = match since.duration_since(SystemTime::UNIX_EPOCH) {
                        Ok(d) => d.as_secs() as i64,
                        Err(e) => -(e.duration().as_secs() as i64),
                    };
                    let threshold = since_secs - 2;
                    let wanted: HashSet<PathBuf> = originals.into_iter().collect();

                    match trash::os_limited::list() {
                        Err(e) => errors.push(format!("ゴミ箱: {e}")),
                        Ok(items) => {
                            // 同じ場所から送った物が複数あれば、いちばん新しい物だけを戻す。
                            let mut newest: std::collections::HashMap<PathBuf, trash::TrashItem> =
                                std::collections::HashMap::new();
                            for it in items.into_iter().filter(|it| {
                                it.time_deleted >= threshold
                                    && wanted.contains(&it.original_parent.join(&it.name))
                            }) {
                                let key = it.original_parent.join(&it.name);
                                if newest.get(&key).is_none_or(|old| it.time_deleted > old.time_deleted) {
                                    newest.insert(key, it);
                                }
                            }
                            let matched: Vec<_> = newest.into_values().collect();
                            if matched.is_empty() {
                                errors.push("ゴミ箱に見つかりません".to_string());
                            } else {
                                let restored: Vec<PathBuf> = matched
                                    .iter()
                                    .map(|it| it.original_parent.join(&it.name))
                                    .collect();
                                match trash::os_limited::restore_all(matched) {
                                    Ok(()) => created = restored,
                                    Err(e) => errors.push(format!("ゴミ箱: {e}")),
                                }
                            }
                        }
                    }
                }
            }

            Outcome {
                label: "元に戻した".to_string(),
                created,
                undo: None,
                errors,
            }
        }
    }
}

/// 操作係。裏のスレッドを 1 本持ち、頼まれた順に 1 つずつ行う。
pub struct Worker {
    tx: Sender<Op>,
    pub rx: Receiver<Event>,
}

impl Worker {
    /// スレッドを起こす。頼みごとに run を呼び、進み具合を Event::Progress で、
    /// 終わったら Event::Done で送る。Progress は前に送ってから 50 ミリ秒以上たったときだけ送る
    /// （送りすぎないように）。送れなくなったら終わる。
    pub fn new() -> Self {
        let (op_tx, op_rx) = crossbeam_channel::unbounded::<Op>();
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<Event>();

        thread::spawn(move || {
            while let Ok(op) = op_rx.recv() {
                let mut last_progress: Option<Instant> = None;
                let mut disconnected = false;
                let out = run(op, &mut |done, total, current| {
                    if disconnected {
                        return;
                    }
                    let now = Instant::now();
                    let should_send = last_progress
                        .is_none_or(|prev| now.duration_since(prev) >= Duration::from_millis(50));
                    if should_send {
                        last_progress = Some(now);
                        if ev_tx
                            .send(Event::Progress {
                                done,
                                total,
                                current: current.to_string(),
                            })
                            .is_err()
                        {
                            disconnected = true;
                        }
                    }
                });
                if disconnected || ev_tx.send(Event::Done(out)).is_err() {
                    break;
                }
            }
        });

        Self {
            tx: op_tx,
            rx: ev_rx,
        }
    }

    pub fn submit(&self, op: Op) {
        let _ = self.tx.send(op);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::time::Duration;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kozues-fileops-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn noop() -> impl FnMut(u64, u64, &str) {
        |_, _, _| {}
    }

    #[test]
    fn unique_names() {
        let d = tmp("unique");
        assert_eq!(unique_dest(&d, OsStr::new("a.txt")), d.join("a.txt"));
        fs::write(d.join("a.txt"), "").unwrap();
        assert_eq!(unique_dest(&d, OsStr::new("a.txt")), d.join("a (2).txt"));
        fs::write(d.join("a (2).txt"), "").unwrap();
        assert_eq!(unique_dest(&d, OsStr::new("a.txt")), d.join("a (3).txt"));
        fs::create_dir(d.join("dir")).unwrap();
        assert_eq!(unique_dest(&d, OsStr::new("dir")), d.join("dir (2)"));
        fs::write(d.join(".bashrc"), "").unwrap();
        assert_eq!(unique_dest(&d, OsStr::new(".bashrc")), d.join(".bashrc (2)"));
        fs::write(d.join("a.tar.gz"), "").unwrap();
        assert_eq!(unique_dest(&d, OsStr::new("a.tar.gz")), d.join("a.tar (2).gz"));
    }

    #[test]
    fn inside() {
        assert!(is_inside(Path::new("/a/b/c"), Path::new("/a/b")));
        assert!(is_inside(Path::new("/a/b"), Path::new("/a/b")));
        assert!(!is_inside(Path::new("/a/bc"), Path::new("/a/b")));
        assert!(!is_inside(Path::new("/a"), Path::new("/a/b")));
    }

    #[test]
    fn copy_tree_with_conflict_and_progress() {
        let d = tmp("copy");
        let src = d.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("f.txt"), "hello").unwrap();
        fs::write(src.join("sub/g.bin"), vec![7u8; 3 * 1024 * 1024]).unwrap();
        fs::set_permissions(src.join("f.txt"), fs::Permissions::from_mode(0o751)).unwrap();
        symlink("f.txt", src.join("link")).unwrap();
        let dest = d.join("dest");
        fs::create_dir(&dest).unwrap();
        fs::create_dir(dest.join("src")).unwrap(); // ぶつかる

        let mut calls = Vec::new();
        let out = run(
            Op::Copy { srcs: vec![src.clone()], dest_dir: dest.clone() },
            &mut |done, total, _| calls.push((done, total)),
        );
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let made = dest.join("src (2)");
        assert_eq!(out.created, vec![made.clone()]);
        assert_eq!(out.label, "コピー: 1 件");
        assert_eq!(fs::read_to_string(made.join("f.txt")).unwrap(), "hello");
        assert_eq!(fs::metadata(made.join("sub/g.bin")).unwrap().len(), 3 * 1024 * 1024);
        assert_eq!(fs::metadata(made.join("f.txt")).unwrap().permissions().mode() & 0o777, 0o751);
        assert_eq!(fs::read_link(made.join("link")).unwrap(), PathBuf::from("f.txt"));
        assert_eq!(out.undo, Some(Undo::TrashCreated { paths: vec![made.clone()] }));
        let total = 5 + 3 * 1024 * 1024;
        assert!(calls.len() >= 3, "1 MiB ごとに知らせる");
        assert!(calls.iter().all(|&(_, t)| t == total));
        assert_eq!(calls.last().unwrap().0, total);
    }

    #[test]
    fn copy_into_itself_fails() {
        let d = tmp("self");
        let src = d.join("a");
        fs::create_dir_all(src.join("b")).unwrap();
        let out = run(Op::Copy { srcs: vec![src.clone()], dest_dir: src.join("b") }, &mut noop());
        assert_eq!(out.errors.len(), 1);
        assert!(out.errors[0].contains("自分の中へはコピーできません"));
        assert!(out.undo.is_none());
        assert!(out.created.is_empty());
    }

    #[test]
    fn copy_file_into_same_dir_duplicates() {
        let d = tmp("dup");
        fs::write(d.join("x.md"), "x").unwrap();
        let out = run(Op::Copy { srcs: vec![d.join("x.md")], dest_dir: d.clone() }, &mut noop());
        assert_eq!(out.created, vec![d.join("x (2).md")]);
        assert_eq!(fs::read_to_string(d.join("x (2).md")).unwrap(), "x");
    }

    #[test]
    fn move_and_undo() {
        let d = tmp("move");
        fs::create_dir(d.join("to")).unwrap();
        fs::write(d.join("a.txt"), "a").unwrap();
        fs::write(d.join("to/a.txt"), "old").unwrap(); // ぶつかる
        let out = run(Op::Move { srcs: vec![d.join("a.txt")], dest_dir: d.join("to") }, &mut noop());
        assert!(out.errors.is_empty());
        assert_eq!(out.label, "移動: 1 件");
        let moved = d.join("to/a (2).txt");
        assert_eq!(out.created, vec![moved.clone()]);
        assert!(!d.join("a.txt").exists());
        let undo = out.undo.clone().unwrap();
        assert_eq!(undo, Undo::MoveBack { pairs: vec![(moved.clone(), d.join("a.txt"))] });
        let back = run(Op::Undo(undo), &mut noop());
        assert!(back.errors.is_empty());
        assert_eq!(back.label, "元に戻した");
        assert!(back.undo.is_none());
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "a");
        assert!(!moved.exists());
    }

    #[test]
    fn move_same_dir_is_noop_and_into_itself_fails() {
        let d = tmp("move2");
        fs::write(d.join("a.txt"), "a").unwrap();
        let out = run(Op::Move { srcs: vec![d.join("a.txt")], dest_dir: d.clone() }, &mut noop());
        assert!(out.errors.is_empty());
        assert!(out.undo.is_none());
        assert_eq!(out.label, "移動: 0 件");
        fs::create_dir_all(d.join("p/q")).unwrap();
        let out = run(Op::Move { srcs: vec![d.join("p")], dest_dir: d.join("p/q") }, &mut noop());
        assert_eq!(out.errors.len(), 1);
        assert!(out.errors[0].contains("自分の中へは移動できません"));
        assert!(d.join("p/q").exists());
    }

    #[test]
    fn rename_and_create() {
        let d = tmp("rename");
        fs::write(d.join("a"), "").unwrap();
        fs::write(d.join("b"), "").unwrap();
        let out = run(Op::Rename { from: d.join("a"), to: d.join("b") }, &mut noop());
        assert_eq!(out.errors.len(), 1);
        assert!(out.errors[0].contains("同じ名前があります"));
        let out = run(Op::Rename { from: d.join("a"), to: d.join("c") }, &mut noop());
        assert!(out.errors.is_empty());
        assert_eq!(out.label, "名前を変更: c");
        assert_eq!(out.undo, Some(Undo::MoveBack { pairs: vec![(d.join("c"), d.join("a"))] }));

        let out = run(Op::CreateFile { path: d.join("new.txt") }, &mut noop());
        assert!(out.errors.is_empty());
        assert_eq!(out.label, "作成: new.txt");
        assert!(d.join("new.txt").is_file());
        assert_eq!(out.undo, Some(Undo::TrashCreated { paths: vec![d.join("new.txt")] }));
        let out = run(Op::CreateFile { path: d.join("new.txt") }, &mut noop());
        assert!(out.errors[0].contains("同じ名前があります"));
        let out = run(Op::CreateDir { path: d.join("nd") }, &mut noop());
        assert!(out.errors.is_empty());
        assert!(d.join("nd").is_dir());
        let out = run(Op::CreateDir { path: d.join("nd") }, &mut noop());
        assert!(out.errors[0].contains("同じ名前があります"));
    }

    #[test]
    fn link_compress_extract() {
        let d = tmp("lce");
        fs::write(d.join("f.txt"), "hi").unwrap();
        fs::create_dir(d.join("dir")).unwrap();
        fs::write(d.join("dir/in.txt"), "in").unwrap();
        let to = d.join("to");
        fs::create_dir(&to).unwrap();

        // リンク：絶対パスを指し、ぶつかれば (2)。
        let out = run(Op::Link { srcs: vec![d.join("f.txt"), d.join("dir")], dest_dir: to.clone() }, &mut noop());
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert_eq!(out.label, "リンクを作成: 2 件");
        assert_eq!(out.created, vec![to.join("f.txt"), to.join("dir")]);
        assert_eq!(fs::read_link(to.join("f.txt")).unwrap(), d.join("f.txt"));
        assert_eq!(fs::read_to_string(to.join("dir/in.txt")).unwrap(), "in");
        assert_eq!(out.undo, Some(Undo::TrashCreated { paths: vec![to.join("f.txt"), to.join("dir")] }));
        let out = run(Op::Link { srcs: vec![d.join("f.txt")], dest_dir: to.clone() }, &mut noop());
        assert_eq!(out.created, vec![to.join("f (2).txt")]);
        assert!(fs::symlink_metadata(to.join("f (2).txt")).unwrap().file_type().is_symlink());

        // 圧縮と展開。
        let zip = d.join("pack.zip");
        let out = run(Op::Compress { srcs: vec![d.join("dir"), d.join("f.txt")], dest: zip.clone() }, &mut noop());
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert_eq!(out.label, "圧縮: pack.zip");
        assert_eq!(out.created, vec![zip.clone()]);
        assert_eq!(out.undo, Some(Undo::TrashCreated { paths: vec![zip.clone()] }));
        let out = run(Op::Compress { srcs: vec![d.join("dir")], dest: zip.clone() }, &mut noop());
        assert_eq!(out.errors.len(), 1, "同じ名前は上書きしない");
        assert!(out.undo.is_none());

        let out = run(Op::Extract { archive: zip.clone(), dest_dir: to.clone() }, &mut noop());
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert_eq!(out.label, "展開: pack");
        assert_eq!(out.created, vec![to.join("pack")]);
        assert_eq!(fs::read_to_string(to.join("pack/dir/in.txt")).unwrap(), "in");
        assert_eq!(out.undo, Some(Undo::TrashCreated { paths: vec![to.join("pack")] }));
        let out = run(Op::Extract { archive: d.join("f.txt"), dest_dir: to.clone() }, &mut noop());
        assert_eq!(out.errors.len(), 1);
    }

    #[test]
    fn worker_reports_done() {
        let d = tmp("worker");
        let w = Worker::new();
        w.submit(Op::CreateDir { path: d.join("w") });
        loop {
            match w.rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Event::Progress { .. } => continue,
                Event::Done(out) => {
                    assert!(out.errors.is_empty());
                    break;
                }
            }
        }
        assert!(d.join("w").is_dir());
    }
}
