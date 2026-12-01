//! 圧縮ファイルを作る・展開する・中身を一覧にする（zip・tar・tar.gz・tar.xz・tar.zst）。
//! 外のコマンドは使わない。展開では、展開先のフォルダの外へ書き出す項目（絶対パス・「..」・
//! リンクをたどった先）を受け付けない。

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

/// 圧縮の形式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    Tar,
    TarGz,
    TarXz,
    TarZst,
}

/// 圧縮ファイルの中の 1 項目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// 圧縮ファイルの中のパス（「/」区切り。フォルダでも最後の「/」は付けない）。
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

/// 拡張子と形式の対応（長い拡張子を先に並べる）。
const FORMAT_EXTS: &[(&str, Format)] = &[
    (".tar.gz", Format::TarGz),
    (".tar.xz", Format::TarXz),
    (".tar.zst", Format::TarZst),
    (".tgz", Format::TarGz),
    (".txz", Format::TarXz),
    (".tzst", Format::TarZst),
    (".zip", Format::Zip),
    (".tar", Format::Tar),
];

/// 名前の終わりから形式を決める（大文字・小文字は区別しない）。
/// `.zip`→Zip、`.tar`→Tar、`.tar.gz`・`.tgz`→TarGz、`.tar.xz`・`.txz`→TarXz、`.tar.zst`・`.tzst`→TarZst。
/// それ以外（`.gz` だけ、`.7z` など）は None。
pub fn format_of(path: &Path) -> Option<Format> {
    let lower = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    for &(ext, fmt) in FORMAT_EXTS {
        if lower.ends_with(ext) {
            return Some(fmt);
        }
    }
    None
}

/// 展開したときのフォルダの名前の元（形式の拡張子を除いた名前）。`foo.tar.gz`→`foo`、`a.b.zip`→`a.b`、`x.TGZ`→`x`。
/// 除くと空になるとき（`.zip` など）は「展開」。
pub fn stem(path: &Path) -> String {
    let Some(file_name) = path.file_name() else {
        return "展開".to_string();
    };
    let name = file_name.to_string_lossy();
    let lower = name.to_ascii_lowercase();
    let stripped = FORMAT_EXTS
        .iter()
        .find_map(|&(ext, _)| {
            if lower.ends_with(ext) {
                Some(&name[..name.len() - ext.len()])
            } else {
                None
            }
        })
        .unwrap_or(name.as_ref());
    if stripped.is_empty() || stripped == "." || stripped == ".." {
        "展開".to_string()
    } else {
        stripped.to_string()
    }
}

/// 中身の一覧（圧縮ファイルの中の順）。`max` 件まで読み、それより多ければ 2 つ目を true にする。
/// 形式が分からない・読めない・壊れているときは Err（人が読む文）。
pub fn list(path: &Path, max: usize) -> Result<(Vec<Entry>, bool), String> {
    let fmt = format_of(path)
        .ok_or_else(|| format!("対応していない形式です: {}", path.display()))?;
    let file = fs::File::open(path).map_err(|e| format!("読み込めません: {e}"))?;
    // tar は中身を頭から読み飛ばして次の項目へ進むので、読む量に上限を付ける（巨大な物・圧縮爆弾で止まらないように）。
    let cap = |r: Box<dyn Read>| r.take(LIST_TAR_BYTES);
    match fmt {
        Format::Zip => list_zip(file, max),
        Format::Tar => list_tar(cap(Box::new(file)), max),
        Format::TarGz => list_tar(cap(Box::new(flate2::read::GzDecoder::new(file))), max),
        Format::TarXz => list_tar(cap(Box::new(liblzma::read::XzDecoder::new(file))), max),
        Format::TarZst => {
            let dec = zstd::stream::read::Decoder::new(file)
                .map_err(|e| format!("zstd を読めません: {e}"))?;
            list_tar(cap(Box::new(dec)), max)
        }
    }
}

/// zip の中身を一覧にする。
fn list_zip(file: fs::File, max: usize) -> Result<(Vec<Entry>, bool), String> {
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("zip を読めません: {e}"))?;
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("zip の項目を読めません: {e}"))?;
        let raw_name = entry
            .name()
            .map_err(|e| format!("zip の項目名を読めません: {e}"))?;
        let name = raw_name.replace('\\', "/").trim_end_matches('/').to_string();
        if name.is_empty() {
            continue;
        }
        if entries.len() >= max {
            return Ok((entries, true));
        }
        entries.push(Entry {
            name,
            size: entry.size(),
            is_dir: entry.is_dir(),
        });
    }
    Ok((entries, false))
}

/// 中身の一覧で、tar を読む量の上限（展開したあとの大きさ）。超えたら、そこまでの一覧を「ほかにもある」として返す。
const LIST_TAR_BYTES: u64 = 256 * 1024 * 1024;

/// tar ストリームの中身を一覧にする。
fn list_tar<R: Read>(reader: R, max: usize) -> Result<(Vec<Entry>, bool), String> {
    let mut archive = tar::Archive::new(reader);
    let iter = archive
        .entries()
        .map_err(|e| format!("tar を読めません: {e}"))?;
    let mut entries = Vec::new();
    for item in iter {
        let entry = match item {
            Ok(e) => e,
            // 上限で切れたときは、読めた所までを返す。
            Err(_) if !entries.is_empty() => return Ok((entries, true)),
            Err(e) => return Err(format!("tar の項目を読めません: {e}")),
        };
        let path = entry
            .path()
            .map_err(|e| format!("tar の項目名を読めません: {e}"))?;
        let name = path.to_string_lossy().trim_end_matches('/').to_string();
        if name.is_empty() {
            continue;
        }
        if entries.len() >= max {
            return Ok((entries, true));
        }
        let is_dir = entry.header().entry_type().is_dir();
        entries.push(Entry {
            name,
            size: entry.size(),
            is_dir,
        });
    }
    Ok((entries, false))
}

/// `sources` を `dest` に圧縮する。形式は `dest` の名前で決める（format_of が None なら Err）。
/// - `dest` がすでにあれば Err（上書きしない。作るときは create_new）。
/// - 中の名前は、それぞれの source の名前から始まる（`/a/b/dir` なら `dir/…`。`/a/b/f.txt` なら `f.txt`）。
/// - フォルダは中を全てたどる。シンボリックリンクはたどらず、リンクとして入れる（tar はリンク、
///   zip はリンクとして入れる。zip で入れられなければ飛ばしてよい）。名前付きパイプ・ソケット・デバイスは飛ばす。
/// - ファイルの権限（下の 9 ビット）を残す。
/// - 途中で失敗したら、作りかけの `dest` を消してから Err を返す（`dest` のほかの物は消さない）。
pub fn compress(sources: &[PathBuf], dest: &Path) -> Result<(), String> {
    let fmt = format_of(dest)
        .ok_or_else(|| format!("対応していない形式です: {}", dest.display()))?;
    // 別のフォルダにある同じ名前の物は、中で名前がぶつかるので一緒に入れない。
    let mut names = std::collections::HashSet::new();
    for s in sources {
        let n = s.file_name().ok_or_else(|| format!("名前を取得できません: {}", s.display()))?;
        if !names.insert(n.to_os_string()) {
            return Err(format!("同じ名前の物は一緒に圧縮できません: {}", n.to_string_lossy()));
        }
    }
    // 圧縮するフォルダの中に作ると、作りかけの自分を読み込んでしまうので断る。
    if let Some(parent) = dest.parent().map(|p| if p.as_os_str().is_empty() { Path::new(".") } else { p })
        && sources.iter().any(|s| fs::symlink_metadata(s).is_ok_and(|m| m.is_dir()) && crate::fileops::is_inside(parent, s))
    {
        return Err("圧縮するフォルダの中には作れません".to_string());
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|e| format!("出力ファイルを作成できません: {e}"))?;

    let result = compress_into(sources, fmt, file);
    if let Err(e) = result {
        let _ = fs::remove_file(dest);
        return Err(e);
    }
    Ok(())
}

/// 開いた出力ファイルへ指定形式で圧縮して書き出す。
fn compress_into(sources: &[PathBuf], fmt: Format, file: fs::File) -> Result<(), String> {
    match fmt {
        Format::Zip => compress_zip(sources, file),
        Format::Tar => {
            let mut f = write_tar(sources, file)?;
            f.flush().map_err(|e| format!("書き込めません: {e}"))?;
            Ok(())
        }
        Format::TarGz => {
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let enc = write_tar(sources, enc)?;
            enc.finish()
                .map_err(|e| format!("gzip を完了できません: {e}"))?;
            Ok(())
        }
        Format::TarXz => {
            let enc = liblzma::write::XzEncoder::new(file, 6);
            let enc = write_tar(sources, enc)?;
            enc.finish()
                .map_err(|e| format!("xz を完了できません: {e}"))?;
            Ok(())
        }
        Format::TarZst => {
            let enc = zstd::stream::write::Encoder::new(file, 0)
                .map_err(|e| format!("zstd を開始できません: {e}"))?;
            let enc = write_tar(sources, enc)?;
            enc.finish()
                .map_err(|e| format!("zstd を完了できません: {e}"))?;
            Ok(())
        }
    }
}

/// zip へ圧縮する。
fn compress_zip(sources: &[PathBuf], file: fs::File) -> Result<(), String> {
    let mut zw = zip::ZipWriter::new(file);
    for src in sources {
        let base = src
            .file_name()
            .ok_or_else(|| format!("名前を取得できません: {}", src.display()))?;
        let arc_name = base.to_string_lossy();
        append_zip_entry(&mut zw, src, &arc_name)?;
    }
    zw.finish()
        .map_err(|e| format!("zip を完了できません: {e}"))?;
    Ok(())
}

/// zip に 1 項目（フォルダなら中身も再帰的に）を追加する。
fn append_zip_entry(
    zw: &mut zip::ZipWriter<fs::File>,
    src: &Path,
    arc_name: &str,
) -> Result<(), String> {
    let meta = fs::symlink_metadata(src).map_err(|e| format!("読み込めません: {e}"))?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(src).map_err(|e| format!("リンクを読めません: {e}"))?;
        if let Some(target_str) = target.to_str() {
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.add_symlink(arc_name, target_str, opts)
                .map_err(|e| format!("zip にリンクを追加できません: {e}"))?;
        }
    } else if ft.is_dir() {
        let mode = meta.permissions().mode() & 0o777;
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(mode);
        zw.add_directory(arc_name, opts)
            .map_err(|e| format!("zip にフォルダを追加できません: {e}"))?;
        for (child_path, child_name) in read_dir_sorted(src)? {
            let child_arc = format!("{arc_name}/{}", child_name.to_string_lossy());
            append_zip_entry(zw, &child_path, &child_arc)?;
        }
    } else if ft.is_file() {
        let mode = meta.permissions().mode() & 0o777;
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(mode)
            // 4 GiB を超えるファイルは ZIP64 で入れる。
            .large_file(meta.len() >= u32::MAX as u64);
        let mut f = open_regular(src)?;
        zw.start_file(arc_name, opts)
            .map_err(|e| format!("zip にファイルを追加できません: {e}"))?;
        io::copy(&mut f, zw).map_err(|e| format!("zip へ書き込めません: {e}"))?;
    }
    // 名前付きパイプ・ソケット・デバイスは飛ばす。
    Ok(())
}

/// tar へ書き出し、終端を閉じた内側のライターを返す。
fn write_tar<W: Write>(sources: &[PathBuf], writer: W) -> Result<W, String> {
    let mut builder = tar::Builder::new(writer);
    builder.follow_symlinks(false);
    for src in sources {
        let base = src
            .file_name()
            .ok_or_else(|| format!("名前を取得できません: {}", src.display()))?;
        let arc_path = PathBuf::from(base);
        append_tar_entry(&mut builder, src, &arc_path)?;
    }
    builder
        .into_inner()
        .map_err(|e| format!("tar を完了できません: {e}"))
}

/// tar に 1 項目（フォルダなら中身も再帰的に）を追加する。
fn append_tar_entry<W: Write>(
    builder: &mut tar::Builder<W>,
    src: &Path,
    arc_path: &Path,
) -> Result<(), String> {
    let meta = fs::symlink_metadata(src).map_err(|e| format!("読み込めません: {e}"))?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(src).map_err(|e| format!("リンクを読めません: {e}"))?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        set_tar_mtime(&mut header, &meta);
        builder
            .append_link(&mut header, arc_path, &target)
            .map_err(|e| format!("tar にリンクを追加できません: {e}"))?;
    } else if ft.is_dir() {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(meta.permissions().mode() & 0o777);
        set_tar_mtime(&mut header, &meta);
        builder
            .append_data(&mut header, arc_path, io::empty())
            .map_err(|e| format!("tar にフォルダを追加できません: {e}"))?;
        for (child_path, child_name) in read_dir_sorted(src)? {
            let child_arc = arc_path.join(child_name);
            append_tar_entry(builder, &child_path, &child_arc)?;
        }
    } else if ft.is_file() {
        let mut f = open_regular(src)?;
        let fmeta = f.metadata().map_err(|e| format!("読み込めません: {e}"))?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(fmeta.len());
        header.set_mode(fmeta.permissions().mode() & 0o777);
        set_tar_mtime(&mut header, &fmeta);
        builder
            .append_data(&mut header, arc_path, &mut f)
            .map_err(|e| format!("tar にファイルを追加できません: {e}"))?;
    }
    // 名前付きパイプ・ソケット・デバイスは飛ばす。
    Ok(())
}

/// ふつうのファイルとして開く（確かめたあとにリンクや名前付きパイプへ差し替えられていても、たどらず止まらない）。
fn open_regular(src: &Path) -> Result<fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(src)
        .map_err(|e| format!("読み込めません: {e}"))?;
    if !f.metadata().map_err(|e| format!("読み込めません: {e}"))?.is_file() {
        return Err(format!("ふつうのファイルではありません: {}", src.display()));
    }
    Ok(f)
}

/// tar ヘッダに更新時刻を設定する。
fn set_tar_mtime(header: &mut tar::Header, meta: &fs::Metadata) {
    if let Ok(Ok(dur)) = meta.modified().map(|t| t.duration_since(UNIX_EPOCH)) {
        header.set_mtime(dur.as_secs());
    }
}

/// フォルダの中身を名前順で取得する。
fn read_dir_sorted(dir: &Path) -> Result<Vec<(PathBuf, OsString)>, String> {
    let mut items = Vec::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("フォルダを読めません: {e}"))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("フォルダを読めません: {e}"))?;
        items.push((entry.path(), entry.file_name()));
    }
    items.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(items)
}

/// `archive` を、`dest_dir` の中に新しく作るフォルダへ展開し、そのフォルダを返す。
/// - フォルダの名前は `stem(archive)`。同じ名前があれば「名前 (2)」「名前 (3)」…（create_dir で作れた物）。
/// - 項目の名前が絶対パス・「..」を含む・展開先の外を指すリンクの下に書くことになる物は、展開せずに Err にする
///   （それまでに書いた物は、作ったフォルダごと残してよい）。
/// - シンボリックリンクは、リンク先が展開先のフォルダの中に収まる物だけ作る（外を指す物は飛ばす）。
///   ハードリンクは飛ばしてよい。
/// - 権限は下の 9 ビットだけ使う（setuid などは落とす）。フォルダは少なくとも 0o700。
/// - 形式が分からなければ Err。
pub fn extract(archive: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let made = std::cell::RefCell::new(None::<PathBuf>);
    let res = extract_inner(archive, dest_dir, &made);
    // 1 つも書かずに失敗したら、作った空のフォルダを片付ける（中に物があれば残す）。
    if res.is_err()
        && let Some(dir) = made.borrow().as_ref()
    {
        let _ = fs::remove_dir(dir);
    }
    res
}

fn extract_inner(archive: &Path, dest_dir: &Path, made: &std::cell::RefCell<Option<PathBuf>>) -> Result<PathBuf, String> {
    let create_extract_dir = |d: &Path, b: &str| {
        let r = create_extract_dir(d, b);
        if let Ok((p, _)) = &r {
            *made.borrow_mut() = Some(p.clone());
        }
        r
    };
    let fmt = format_of(archive)
        .ok_or_else(|| format!("対応していない形式です: {}", archive.display()))?;
    let file = fs::File::open(archive).map_err(|e| format!("読み込めません: {e}"))?;
    let base_name = stem(archive);

    match fmt {
        Format::Zip => {
            let mut zip_archive =
                zip::ZipArchive::new(file).map_err(|e| format!("zip を読めません: {e}"))?;
            let (out_dir, canon_root) = create_extract_dir(dest_dir, &base_name)?;
            extract_zip(&mut zip_archive, &out_dir, &canon_root)?;
            Ok(out_dir)
        }
        Format::Tar => {
            let (out_dir, canon_root) = create_extract_dir(dest_dir, &base_name)?;
            extract_tar(file, &out_dir, &canon_root)?;
            Ok(out_dir)
        }
        Format::TarGz => {
            let (out_dir, canon_root) = create_extract_dir(dest_dir, &base_name)?;
            extract_tar(flate2::read::GzDecoder::new(file), &out_dir, &canon_root)?;
            Ok(out_dir)
        }
        Format::TarXz => {
            let (out_dir, canon_root) = create_extract_dir(dest_dir, &base_name)?;
            extract_tar(liblzma::read::XzDecoder::new(file), &out_dir, &canon_root)?;
            Ok(out_dir)
        }
        Format::TarZst => {
            let dec = zstd::stream::read::Decoder::new(file)
                .map_err(|e| format!("zstd を読めません: {e}"))?;
            let (out_dir, canon_root) = create_extract_dir(dest_dir, &base_name)?;
            extract_tar(dec, &out_dir, &canon_root)?;
            Ok(out_dir)
        }
    }
}

/// 展開先の新しいフォルダを作り、(作ったパス, canonicalize 済みパス) を返す。
fn create_extract_dir(dest_dir: &Path, base: &str) -> Result<(PathBuf, PathBuf), String> {
    let out_dir = create_unique_dir(dest_dir, base)?;
    let canon_root =
        fs::canonicalize(&out_dir).map_err(|e| format!("展開先を確認できません: {e}"))?;
    Ok((out_dir, canon_root))
}

/// `dest_dir` の中に `base` または `base (2)` … のフォルダを新しく作る。
fn create_unique_dir(dest_dir: &Path, base: &str) -> Result<PathBuf, String> {
    let first = dest_dir.join(base);
    match fs::create_dir(&first) {
        Ok(()) => return Ok(first),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("展開先フォルダを作成できません: {e}")),
    }
    for n in 2u64.. {
        let cand = dest_dir.join(format!("{base} ({n})"));
        match fs::create_dir(&cand) {
            Ok(()) => return Ok(cand),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("展開先フォルダを作成できません: {e}")),
        }
    }
    Err("展開先フォルダの名前を決められません".to_string())
}

/// zip を安全に展開する。
fn extract_zip(
    archive: &mut zip::ZipArchive<fs::File>,
    out_dir: &Path,
    canon_root: &Path,
) -> Result<(), String> {
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("zip の項目を読めません: {e}"))?;
        let raw_name = entry
            .name()
            .map_err(|e| format!("zip の項目名を読めません: {e}"))?
            .into_owned();
        let raw_check = raw_name.replace('\\', "/");
        sanitize_rel_path(Path::new(&raw_check))?;
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(format!("展開先の外を指す項目があります: {raw_name}"));
        };
        let Some(rel_path) = sanitize_rel_path(&enclosed)? else {
            continue;
        };
        let mode = entry.unix_mode();

        if entry.is_symlink() {
            let mut buf = Vec::new();
            // リンク先はパスなので、長すぎる物（圧縮爆弾など）は読まない。
            (&mut entry)
                .take(4097)
                .read_to_end(&mut buf)
                .map_err(|e| format!("zip のリンクを読めません: {e}"))?;
            if buf.len() > 4096 {
                continue;
            }
            let target = Path::new(OsStr::from_bytes(&buf));
            extract_symlink(out_dir, canon_root, &rel_path, target)?;
        } else if entry.is_dir() {
            let (dir_path, _) = ensure_safe_dir(out_dir, canon_root, &rel_path)?;
            if let Some(m) = mode {
                set_dir_permissions_safe(&dir_path, m)?;
            }
        } else {
            extract_regular_file(out_dir, canon_root, &rel_path, &mut entry, mode)?;
        }
    }
    Ok(())
}

/// tar ストリームを安全に展開する。
fn extract_tar<R: Read>(reader: R, out_dir: &Path, canon_root: &Path) -> Result<(), String> {
    let mut archive = tar::Archive::new(reader);
    let iter = archive
        .entries()
        .map_err(|e| format!("tar を読めません: {e}"))?;
    for item in iter {
        let mut entry = item.map_err(|e| format!("tar の項目を読めません: {e}"))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("tar の項目名を読めません: {e}"))?
            .into_owned();
        let Some(rel_path) = sanitize_rel_path(&raw_path)? else {
            continue;
        };
        let entry_type = entry.header().entry_type();
        let mode = entry.header().mode().ok();

        if entry_type.is_dir() {
            let (dir_path, _) = ensure_safe_dir(out_dir, canon_root, &rel_path)?;
            if let Some(m) = mode {
                set_dir_permissions_safe(&dir_path, m)?;
            }
        } else if entry_type.is_file() {
            extract_regular_file(out_dir, canon_root, &rel_path, &mut entry, mode)?;
        } else if entry_type.is_symlink() {
            let Some(target) = entry
                .link_name()
                .map_err(|e| format!("tar のリンク先を読めません: {e}"))?
            else {
                continue;
            };
            extract_symlink(out_dir, canon_root, &rel_path, target.as_ref())?;
        }
        // ハードリンク・特殊ファイルは飛ばす。
    }
    Ok(())
}

/// 項目パスを検査し、絶対パスや「..」を拒否した相対パスを返す（空なら None）。
fn sanitize_rel_path(raw: &Path) -> Result<Option<PathBuf>, String> {
    if raw.is_absolute() {
        return Err(format!("展開先の外を指す項目があります: {}", raw.display()));
    }
    let mut clean = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("展開先の外を指す項目があります: {}", raw.display()));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(clean))
    }
}

/// 展開先の配下に相対パス `rel_dir` のフォルダを安全に用意し、(パス, canonicalize 済みパス) を返す。
fn ensure_safe_dir(
    out_dir: &Path,
    canon_root: &Path,
    rel_dir: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    let mut cur = out_dir.to_path_buf();
    for comp in rel_dir.components() {
        let Component::Normal(part) = comp else {
            return Err(format!(
                "展開先の外を指す項目があります: {}",
                rel_dir.display()
            ));
        };
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                // リンクの下へは、中を指していても書かない（リンクを組み合わせて外へ出る手口を断つ）。
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "リンクの下には書き出せません: {}",
                        rel_dir.display()
                    ));
                } else if !meta.is_dir() {
                    return Err(format!(
                        "フォルダではない場所へ書き出せません: {}",
                        rel_dir.display()
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(|e| format!("フォルダを作成できません: {e}"))?;
            }
            Err(e) => return Err(format!("展開先を確認できません: {e}")),
        }
    }
    let canon = fs::canonicalize(&cur).map_err(|e| format!("展開先を確認できません: {e}"))?;
    if !canon.starts_with(canon_root) {
        return Err(format!(
            "展開先の外を指す項目があります: {}",
            rel_dir.display()
        ));
    }
    Ok((cur, canon))
}

/// 書き出し先 `rel_path` の親フォルダを安全に用意する。
fn ensure_safe_parent(
    out_dir: &Path,
    canon_root: &Path,
    rel_path: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    match rel_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            ensure_safe_dir(out_dir, canon_root, parent)
        }
        _ => Ok((out_dir.to_path_buf(), canon_root.to_path_buf())),
    }
}

/// 通常ファイルを `create_new` で安全に書き出し、下の 9 ビットの権限を設定する。
fn extract_regular_file<R: Read>(
    out_dir: &Path,
    canon_root: &Path,
    rel_path: &Path,
    reader: &mut R,
    mode: Option<u32>,
) -> Result<(), String> {
    let (parent_dir, _) = ensure_safe_parent(out_dir, canon_root, rel_path)?;
    let file_name = rel_path
        .file_name()
        .ok_or_else(|| format!("不正な項目名です: {}", rel_path.display()))?;
    let dest_path = parent_dir.join(file_name);
    let mut out_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest_path)
        .map_err(|e| format!("ファイルを書き出せません: {e}"))?;
    io::copy(reader, &mut out_file).map_err(|e| format!("展開中に書き込めません: {e}"))?;
    if let Some(m) = mode {
        out_file
            .set_permissions(fs::Permissions::from_mode(m & 0o777))
            .map_err(|e| format!("権限を設定できません: {e}"))?;
    }
    Ok(())
}

/// シンボリックリンクが展開先のフォルダの中に収まる場合だけ作成する（外を指す物は飛ばす）。
fn extract_symlink(
    out_dir: &Path,
    canon_root: &Path,
    rel_path: &Path,
    target: &Path,
) -> Result<(), String> {
    if !is_symlink_target_plausibly_inside(rel_path, target) {
        return Ok(());
    }
    let (parent_dir, canon_parent) = ensure_safe_parent(out_dir, canon_root, rel_path)?;
    if !is_symlink_target_inside(&canon_parent, canon_root, target) {
        return Ok(());
    }
    let file_name = rel_path
        .file_name()
        .ok_or_else(|| format!("不正な項目名です: {}", rel_path.display()))?;
    let dest_path = parent_dir.join(file_name);
    symlink(target, &dest_path).map_err(|e| format!("リンクを作成できません: {e}"))?;
    Ok(())
}

/// 親フォルダを作る前に、論理パス上で明らかに展開先の外を指すリンクを弾く。
fn is_symlink_target_plausibly_inside(rel_link: &Path, target: &Path) -> bool {
    if target.as_os_str().is_empty() || target.is_absolute() {
        return false;
    }
    let mut depth: usize = 0;
    if let Some(parent) = rel_link.parent() {
        for comp in parent.components() {
            if matches!(comp, Component::Normal(_)) {
                depth += 1;
            }
        }
    }
    // 「..」は先頭に続く物だけ許す（「a/..」のように名前のあとで戻ると、a がリンクのとき外へ出られるため）。
    let mut seen_normal = false;
    for comp in target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) => {
                seen_normal = true;
                depth += 1;
            }
            Component::ParentDir => {
                if depth == 0 || seen_normal {
                    return false;
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

/// canonicalize 済みの親フォルダを起点に、リンク先が展開先の中に収まるかを確かめる。
fn is_symlink_target_inside(canon_parent: &Path, canon_root: &Path, target: &Path) -> bool {
    if target.as_os_str().is_empty() || target.is_absolute() {
        return false;
    }
    let Ok(rel_parent) = canon_parent.strip_prefix(canon_root) else {
        return false;
    };
    let mut parts: Vec<OsString> = Vec::new();
    for comp in rel_parent.components() {
        if let Component::Normal(p) = comp {
            parts.push(p.to_os_string());
        }
    }
    for comp in target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(p) => parts.push(p.to_os_string()),
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return false;
                }
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    // 解決先のうち既に存在する最長の親を canonicalize して、既存リンク経由の脱出も防ぐ。
    let mut resolved = canon_root.to_path_buf();
    for p in &parts {
        resolved.push(p);
    }
    let mut check = resolved.as_path();
    loop {
        if let Ok(canon) = fs::canonicalize(check) {
            return canon.starts_with(canon_root);
        }
        match check.parent() {
            Some(p) if !p.as_os_str().is_empty() => check = p,
            _ => return false,
        }
    }
}

/// フォルダの権限を安全な範囲（下の 9 ビット、かつ最低 0o700）に設定する。
fn set_dir_permissions_safe(dir_path: &Path, mode: u32) -> Result<(), String> {
    let meta = fs::symlink_metadata(dir_path).map_err(|e| format!("権限を確認できません: {e}"))?;
    if meta.file_type().is_dir() {
        let safe_mode = (mode & 0o777) | 0o700;
        fs::set_permissions(dir_path, fs::Permissions::from_mode(safe_mode))
            .map_err(|e| format!("権限を設定できません: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kozues-archive-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// 試しのフォルダ：src/dir/a.txt・src/dir/sub/b.bin（実行権限）・src/dir/link → a.txt・src/top.txt。
    fn sample(root: &Path) -> (PathBuf, PathBuf) {
        let src = root.join("src");
        let dir = src.join("dir");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.txt"), "hello\n").unwrap();
        fs::write(dir.join("sub/b.bin"), [0u8, 1, 2, 255]).unwrap();
        fs::set_permissions(dir.join("sub/b.bin"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("a.txt", dir.join("link")).unwrap();
        fs::write(src.join("top.txt"), "top").unwrap();
        (dir, src.join("top.txt"))
    }

    #[test]
    fn formats() {
        assert_eq!(format_of(Path::new("a.zip")), Some(Format::Zip));
        assert_eq!(format_of(Path::new("A.ZIP")), Some(Format::Zip));
        assert_eq!(format_of(Path::new("a.tar")), Some(Format::Tar));
        assert_eq!(format_of(Path::new("a.tar.gz")), Some(Format::TarGz));
        assert_eq!(format_of(Path::new("a.tgz")), Some(Format::TarGz));
        assert_eq!(format_of(Path::new("a.tar.xz")), Some(Format::TarXz));
        assert_eq!(format_of(Path::new("a.txz")), Some(Format::TarXz));
        assert_eq!(format_of(Path::new("a.tar.zst")), Some(Format::TarZst));
        assert_eq!(format_of(Path::new("a.tzst")), Some(Format::TarZst));
        assert_eq!(format_of(Path::new("a.gz")), None);
        assert_eq!(format_of(Path::new("a.7z")), None);
        assert_eq!(format_of(Path::new("zip")), None);
        assert_eq!(stem(Path::new("/x/foo.tar.gz")), "foo");
        assert_eq!(stem(Path::new("a.b.zip")), "a.b");
        assert_eq!(stem(Path::new("x.TGZ")), "x");
        assert_eq!(stem(Path::new(".zip")), "展開");
    }

    #[test]
    fn roundtrip_all_formats() {
        for ext in ["zip", "tar", "tar.gz", "tar.xz", "tar.zst"] {
            let root = tmp(&format!("rt-{}", ext.replace('.', "_")));
            let (dir, top) = sample(&root);
            let dest = root.join(format!("out.{ext}"));
            compress(&[dir.clone(), top.clone()], &dest).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert!(dest.is_file());

            let (entries, more) = list(&dest, 100).unwrap();
            assert!(!more);
            let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
            for want in ["dir", "dir/a.txt", "dir/sub", "dir/sub/b.bin", "top.txt"] {
                assert!(names.contains(&want), "{ext}: {want} がない: {names:?}");
            }
            let a = entries.iter().find(|e| e.name == "dir/a.txt").unwrap();
            assert_eq!(a.size, 6);
            assert!(!a.is_dir);
            assert!(entries.iter().find(|e| e.name == "dir/sub").unwrap().is_dir);
            assert!(names.iter().all(|n| !n.ends_with('/')), "{ext}: {names:?}");

            let out = extract(&dest, &root).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert_eq!(out, root.join("out"));
            assert_eq!(fs::read_to_string(out.join("dir/a.txt")).unwrap(), "hello\n");
            assert_eq!(fs::read(out.join("dir/sub/b.bin")).unwrap(), vec![0u8, 1, 2, 255]);
            assert_eq!(fs::read_to_string(out.join("top.txt")).unwrap(), "top");
            let mode = fs::metadata(out.join("dir/sub/b.bin")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755, "{ext}");
            // リンクはリンクのまま（zip で入れられなかった場合は、無くてもよい）。
            if let Ok(m) = fs::symlink_metadata(out.join("dir/link")) {
                assert!(m.file_type().is_symlink(), "{ext}");
                assert_eq!(fs::read_link(out.join("dir/link")).unwrap(), PathBuf::from("a.txt"));
            } else {
                assert_eq!(ext, "zip", "tar はリンクを残す");
            }

            // もう一度展開すると「out (2)」。
            assert_eq!(extract(&dest, &root).unwrap(), root.join("out (2)"));
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn compress_does_not_overwrite_and_cleans_up() {
        let root = tmp("nooverwrite");
        let (dir, _) = sample(&root);
        let dest = root.join("x.zip");
        fs::write(&dest, "keep").unwrap();
        assert!(compress(std::slice::from_ref(&dir), &dest).is_err());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "keep");
        // 形式が分からない。
        assert!(compress(std::slice::from_ref(&dir), &root.join("x.rar")).is_err());
        assert!(!root.join("x.rar").exists());
        // 圧縮するフォルダの中には作らない。
        assert!(compress(std::slice::from_ref(&dir), &dir.join("self.zip")).is_err());
        assert!(!dir.join("self.zip").exists());
        // 元が無い：作りかけを残さない。
        let missing = root.join("nothing-here");
        assert!(compress(&[missing], &root.join("y.tar.gz")).is_err());
        assert!(!root.join("y.tar.gz").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_limit() {
        let root = tmp("limit");
        let d = root.join("many");
        fs::create_dir_all(&d).unwrap();
        for i in 0..30 {
            fs::write(d.join(format!("f{i:02}")), "x").unwrap();
        }
        let dest = root.join("m.tar");
        compress(&[d], &dest).unwrap();
        let (v, more) = list(&dest, 10).unwrap();
        assert_eq!(v.len(), 10);
        assert!(more);
        assert!(list(&root.join("m.tar.gz"), 10).is_err(), "無いファイル");
        fs::write(root.join("bad.zip"), "not a zip").unwrap();
        assert!(list(&root.join("bad.zip"), 10).is_err());
        assert!(extract(&root.join("bad.zip"), &root).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_slip_is_rejected() {
        let root = tmp("zipslip");
        let evil = root.join("evil.zip");
        {
            let f = fs::File::create(&evil).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default();
            z.start_file("ok.txt", opt).unwrap();
            z.write_all(b"fine").unwrap();
            z.start_file("../escaped.txt", opt).unwrap();
            z.write_all(b"bad").unwrap();
            z.finish().unwrap();
        }
        let dest = root.join("into");
        fs::create_dir_all(&dest).unwrap();
        assert!(extract(&evil, &dest).is_err());
        assert!(!dest.join("escaped.txt").exists());
        assert!(!root.join("escaped.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tar_slip_and_symlink_escape_are_rejected() {
        let root = tmp("tarslip");
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();

        // 「..」の項目。
        let evil = root.join("evil.tar");
        {
            let mut b = tar::Builder::new(fs::File::create(&evil).unwrap());
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            // set_path は「..」を拒むので、名前の欄に直接書く。
            let name = b"../escaped.txt";
            h.as_old_mut().name[..name.len()].copy_from_slice(name);
            h.set_cksum();
            b.append(&h, &b"bad"[..]).unwrap();
            b.finish().unwrap();
        }
        let dest = root.join("into");
        fs::create_dir_all(&dest).unwrap();
        assert!(extract(&evil, &dest).is_err());
        assert!(!dest.join("escaped.txt").exists());
        assert!(!root.join("escaped.txt").exists());

        // 外を指すリンクを作ってから、その下へ書く項目。
        let evil2 = root.join("evil2.tar");
        {
            let mut b = tar::Builder::new(fs::File::create(&evil2).unwrap());
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            h.set_mode(0o777);
            b.append_link(&mut h, "esc", &outside).unwrap();
            let mut h2 = tar::Header::new_gnu();
            h2.set_size(3);
            h2.set_mode(0o644);
            h2.set_entry_type(tar::EntryType::Regular);
            b.append_data(&mut h2, "esc/pwned.txt", &b"bad"[..]).unwrap();
            b.finish().unwrap();
        }
        let _ = extract(&evil2, &dest);
        assert!(!outside.join("pwned.txt").exists(), "リンクをたどって外へ書いた");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn chained_symlinks_cannot_escape() {
        let root = tmp("chain");
        let evil = root.join("chain.tar");
        {
            let mut b = tar::Builder::new(fs::File::create(&evil).unwrap());
            let link = |b: &mut tar::Builder<fs::File>, name: &str, target: &str| {
                let mut h = tar::Header::new_gnu();
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                h.set_mode(0o777);
                b.append_link(&mut h, name, target).unwrap();
            };
            link(&mut b, "sub/a", "..");
            link(&mut b, "sub/x", "a/..");
            link(&mut b, "sub/y", "a/../..");
            link(&mut b, "sub/ok", "../top");
            b.finish().unwrap();
        }
        let dest = root.join("into");
        fs::create_dir_all(&dest).unwrap();
        let out = extract(&evil, &dest).unwrap();
        // 名前のあとで「..」に戻るリンクは作らない。
        assert!(fs::symlink_metadata(out.join("sub/x")).is_err());
        assert!(fs::symlink_metadata(out.join("sub/y")).is_err());
        // 先頭の「..」だけで中に収まる物は作る。
        assert!(fs::symlink_metadata(out.join("sub/a")).unwrap().file_type().is_symlink());
        assert!(fs::symlink_metadata(out.join("sub/ok")).unwrap().file_type().is_symlink());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn duplicate_names_and_empty_dir_cleanup() {
        let root = tmp("dups");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        fs::write(root.join("a/n.txt"), "1").unwrap();
        fs::write(root.join("b/n.txt"), "2").unwrap();
        let e = compress(&[root.join("a/n.txt"), root.join("b/n.txt")], &root.join("d.zip")).unwrap_err();
        assert!(e.contains("同じ名前"), "{e}");
        assert!(!root.join("d.zip").exists());
        // 壊れた tar.gz を展開しても、空のフォルダを残さない。
        fs::write(root.join("bad.tar.gz"), "not gzip").unwrap();
        assert!(extract(&root.join("bad.tar.gz"), &root).is_err());
        assert!(!root.join("bad").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn setuid_is_dropped() {
        let root = tmp("suid");
        let f = root.join("s");
        fs::write(&f, "x").unwrap();
        let evil = root.join("s.tar");
        {
            let mut b = tar::Builder::new(fs::File::create(&evil).unwrap());
            let mut h = tar::Header::new_gnu();
            h.set_size(1);
            h.set_mode(0o4755);
            h.set_entry_type(tar::EntryType::Regular);
            b.append_data(&mut h, "s", &b"x"[..]).unwrap();
            b.finish().unwrap();
        }
        let out = extract(&evil, &root.join("o").tap_mkdir()).unwrap();
        let mode = fs::metadata(out.join("s")).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o755);
        let _ = fs::remove_dir_all(&root);
    }

    trait TapMkdir {
        fn tap_mkdir(self) -> Self;
    }
    impl TapMkdir for PathBuf {
        fn tap_mkdir(self) -> Self {
            fs::create_dir_all(&self).unwrap();
            self
        }
    }
}
