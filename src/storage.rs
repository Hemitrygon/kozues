//! ストレージの使用量。/proc/mounts と statvfs、/sys/class/block を読む（外のコマンドは呼ばない）。

use std::path::{Path, PathBuf};

/// 1 つの物理ストレージ（ディスク）の使用量。マウントしているファイルシステムの合計。
#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    /// nvme0n1・sda など。
    pub name: String,
    /// 型番（読めなければ空）。
    pub model: String,
    pub removable: bool,
    pub kind: DiskKind,
    pub used: u64,
    pub total: u64,
    /// マウントしている場所（ファイルシステムごとに 1 つ）。
    pub mounts: Vec<String>,
}

/// ディスクの種類（アイコンを選ぶため）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DiskKind {
    Nvme,
    Ssd,
    Hdd,
    Usb,
    Sd,
}

impl DiskKind {
    /// Nerd Font のアイコン。
    pub fn icon(self) -> char {
        match self {
            DiskKind::Nvme => '\u{f08ae}',
            DiskKind::Ssd => '\u{f0a0}',
            DiskKind::Hdd => '\u{f02ca}',
            DiskKind::Usb => '\u{f129e}',
            DiskKind::Sd => '\u{f0479}',
        }
    }

    /// /sys/class/block の中身から決める。
    fn detect(disk: &str) -> Self {
        let sys = PathBuf::from("/sys/class/block").join(disk);
        let real = std::fs::canonicalize(&sys).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        if disk.starts_with("mmcblk") {
            DiskKind::Sd
        } else if real.contains("/usb") {
            DiskKind::Usb
        } else if disk.starts_with("nvme") {
            DiskKind::Nvme
        } else if read_trim(&format!("/sys/class/block/{disk}/queue/rotational")) == "1" {
            DiskKind::Hdd
        } else {
            DiskKind::Ssd
        }
    }
}

/// その場所のファイルシステムの（使用量, 全体）。Dolphin と同じく「全体 − 空き」を使用量とする。
pub fn usage_of(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c は NUL で終わる文字列、st は書き込める statvfs。
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let unit = if st.f_frsize > 0 { st.f_frsize } else { st.f_bsize } as u64;
    let total = (st.f_blocks as u64).saturating_mul(unit);
    let avail = (st.f_bavail as u64).saturating_mul(unit);
    (total > 0).then(|| (total.saturating_sub(avail), total))
}

/// 全ての物理ストレージの使用量（マウントしている物だけ）。ループ・zram などは除く。
pub fn disks() -> Vec<Disk> {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<Disk> = Vec::new();
    for (dev, mnt) in parse_mounts(&mounts) {
        // /dev/mapper/… などのリンクを、/sys の名前（dm-0 など）に直す。
        let Some(name) = std::fs::canonicalize(&dev).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())) else {
            continue;
        };
        // btrfs のサブボリュームのように、同じ物が何か所にもマウントされていれば 1 回だけ数える。
        if seen.contains(&name) {
            continue;
        }
        let mut parents = physical_disks(&name, 0);
        parents.sort();
        parents.dedup();
        if parents.is_empty() {
            continue;
        }
        // 測れたときだけ「数えた」にする（同じ物の別の場所で測れることがあるので）。
        let Some((used, total)) = usage_of(Path::new(&mnt)) else { continue };
        seen.push(name.clone());
        let key = parents.join("+");
        match out.iter_mut().find(|d| d.name == key) {
            Some(d) => {
                d.used = d.used.saturating_add(used);
                d.total = d.total.saturating_add(total);
                d.mounts.push(mnt);
            }
            None => out.push(Disk {
                model: read_trim(&format!("/sys/class/block/{}/device/model", parents[0])),
                removable: read_trim(&format!("/sys/class/block/{}/removable", parents[0])) == "1",
                kind: DiskKind::detect(&parents[0]),
                name: key,
                used,
                total,
                mounts: vec![mnt],
            }),
        }
    }
    // 取り外せない物を先に。
    out.sort_by_key(|d| d.removable || d.kind == DiskKind::Usb);
    out
}

/// /proc/mounts から、/dev の物の（デバイス, マウントの場所）。場所の「\040」などは元の文字に戻す。
fn parse_mounts(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let dev = unescape(f.next()?);
            let mnt = unescape(f.next()?);
            dev.starts_with("/dev/").then_some((dev, mnt))
        })
        .collect()
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && (b'0'..=b'3').contains(&b[i + 1]) && b[i + 2..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// ブロックデバイスの名前から、元の物理ディスクの名前（区画なら親、dm や md なら下の物をたどる）。
pub(crate) fn physical_disks(name: &str, depth: u8) -> Vec<String> {
    if depth > 8 || ["loop", "zram", "ram", "nbd"].iter().any(|p| name.starts_with(p)) {
        return Vec::new();
    }
    let sys = PathBuf::from("/sys/class/block").join(name);
    if !sys.exists() {
        return Vec::new();
    }
    // 暗号化・LVM・RAID など：下にある物をたどる。
    if let Ok(rd) = std::fs::read_dir(sys.join("slaves")) {
        let slaves: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        // 下に物があれば、それをたどった結果を返す（全てループなどで除かれたら、物理ディスクはない）。
        if !slaves.is_empty() {
            return slaves.iter().flat_map(|n| physical_disks(n, depth + 1)).collect();
        }
    }
    // 区画なら、/sys の上のフォルダがディスク。
    if sys.join("partition").exists()
        && let Some(parent) = std::fs::canonicalize(&sys).ok().and_then(|p| p.parent().and_then(|q| q.file_name()).map(|n| n.to_string_lossy().into_owned()))
    {
        return physical_disks(&parent, depth + 1);
    }
    vec![name.to_string()]
}

/// /dev の名前（/dev/sda1・/dev/mapper/… など）から、元の物理ディスクの名前（sda など）。
pub fn disk_of(dev: &str) -> Option<String> {
    let real = std::fs::canonicalize(dev).ok()?;
    let name = real.file_name()?.to_string_lossy().into_owned();
    physical_disks(&name, 0).into_iter().next()
}

fn read_trim(path: &str) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounts() {
        let m = parse_mounts("/dev/sda1 /mnt/a\\040b ext4 rw 0 0\nproc /proc proc rw 0 0\n/dev/sdb /x vfat rw 0 0\n");
        assert_eq!(m, vec![("/dev/sda1".into(), "/mnt/a b".into()), ("/dev/sdb".into(), "/x".into())]);
        assert_eq!(unescape("a\\134b\\"), "a\\b\\");
    }

    #[test]
    fn real() {
        let (used, total) = usage_of(Path::new("/")).unwrap();
        assert!(total > 0 && used <= total);
        // 本物も読める（中身は環境しだい）。
        for d in disks() {
            assert!(d.used <= d.total, "{d:?}");
        }
    }
}
