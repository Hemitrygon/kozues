//! このソフト自身のメモリ・CPU の使用量と、権限・所有者の表示用の文字。
//! /proc と /etc/passwd・/etc/group を読む（Linux 用）。

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 測り直す間隔。
const INTERVAL: Duration = Duration::from_secs(1);
/// /proc の CPU 時間の単位（1 秒あたり）の、sysconf で分からなかったときの値。
const TICKS_PER_SEC: f64 = 100.0;

/// メモリと CPU の使用率、メインのストレージの使用量を、1 秒ごとに測る。
pub struct Usage {
    /// メモリ（PSS。共有ライブラリなどの共有している分は、使っているプロセスの数で割った分だけ数える）。
    /// KDE のシステムモニターの「メモリ」と同じ値。読めなければ、共有の分を除いた RSS。
    pub rss: u64,
    /// 直前の 1 秒の CPU の使用率（%。全ての CPU を合わせて 100%。システムモニターと同じ）。
    pub cpu: f32,
    /// メインのストレージ（/）の（使用量, 全体）。
    pub disk: Option<(u64, u64)>,
    /// CPU の数。
    ncpu: f64,
    /// CPU 時間の単位（1 秒あたり）。
    ticks_per_sec: f64,
    /// 前に測った時刻（読めなくても 1 秒ごとにする）。
    last_tick: Option<Instant>,
    last: Option<(Instant, u64)>,
}

impl Usage {
    pub fn new() -> Self {
        let ncpu = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
        // SAFETY: sysconf は引数の値を読むだけ。
        let tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let ticks_per_sec = if tck > 0 { tck as f64 } else { TICKS_PER_SEC };
        let mut u = Usage { rss: 0, cpu: 0.0, disk: None, ncpu, ticks_per_sec, last_tick: None, last: None };
        u.sample();
        u
    }

    /// 間隔が過ぎていれば測り直す。表示が変わったら true。
    pub fn tick(&mut self) -> bool {
        match self.last_tick {
            Some(t) if t.elapsed() < INTERVAL => false,
            _ => self.sample(),
        }
    }

    fn sample(&mut self) -> bool {
        let before = (self.rss, self.cpu, self.disk);
        self.last_tick = Some(Instant::now());
        let mem = std::fs::read_to_string("/proc/self/smaps_rollup")
            .ok()
            .and_then(|s| parse_pss(&s))
            .or_else(|| std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| parse_statm_private(&s)));
        if let Some(m) = mem {
            self.rss = m;
        }
        self.disk = crate::storage::usage_of(std::path::Path::new("/"));
        let now = Instant::now();
        if let Some(ticks) = std::fs::read_to_string("/proc/self/stat").ok().and_then(|s| parse_cpu_ticks(&s)) {
            if let Some((t, prev)) = self.last {
                let secs = now.duration_since(t).as_secs_f64();
                if secs > 0.0 {
                    self.cpu = ((ticks.saturating_sub(prev)) as f64 / self.ticks_per_sec / secs / self.ncpu * 100.0) as f32;
                }
            }
            self.last = Some((now, ticks));
        }
        before != (self.rss, self.cpu, self.disk)
    }
}

/// /proc/self/smaps_rollup の Pss（kB）をバイトで。
fn parse_pss(rollup: &str) -> Option<u64> {
    let line = rollup.lines().find(|l| l.starts_with("Pss:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// /proc/self/statm の「常駐 − 共有」（ページ数）をバイトで。
fn parse_statm_private(statm: &str) -> Option<u64> {
    let f: Vec<u64> = statm.split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    Some(f.get(1)?.saturating_sub(*f.get(2)?) * page)
}

/// /proc/self/stat の utime + stime（単位は 1/100 秒）。名前に空白や括弧があってもよいよう、最後の「)」の後ろを読む。
fn parse_cpu_ticks(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // 「)」の後ろは 3 番目の項目（state）から始まる。utime は 14 番目、stime は 15 番目。
    let utime: u64 = f.get(11)?.parse().ok()?;
    let stime: u64 = f.get(12)?.parse().ok()?;
    Some(utime + stime)
}

/// root 権限（実効 uid が 0）で動いているか。
pub fn is_root() -> bool {
    static ROOT: OnceLock<bool> = OnceLock::new();
    *ROOT.get_or_init(|| {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                let line = s.lines().find(|l| l.starts_with("Uid:"))?;
                line.split_whitespace().nth(2).map(|e| e == "0")
            })
            .unwrap_or(false)
    })
}

/// 権限を「rwxr-xr-x」の形に（setuid・setgid・sticky も ls と同じ記号で）。
pub fn perm_string(mode: u32) -> String {
    let bit = |m: u32, c: char| if mode & m != 0 { c } else { '-' };
    let special = |x: u32, s: u32, on: char, off: char| match (mode & x != 0, mode & s != 0) {
        (true, true) => on,
        (false, true) => off,
        (true, false) => 'x',
        (false, false) => '-',
    };
    [
        bit(0o400, 'r'),
        bit(0o200, 'w'),
        special(0o100, 0o4000, 's', 'S'),
        bit(0o040, 'r'),
        bit(0o020, 'w'),
        special(0o010, 0o2000, 's', 'S'),
        bit(0o004, 'r'),
        bit(0o002, 'w'),
        special(0o001, 0o1000, 't', 'T'),
    ]
    .iter()
    .collect()
}

/// ファイルの種類（st_mode の上のビット）の名前。
pub fn file_type_name(mode: u32) -> &'static str {
    match mode & 0o170000 {
        0o040000 => "フォルダ",
        0o100000 => "ファイル",
        0o120000 => "リンク",
        0o010000 => "名前付きパイプ",
        0o140000 => "ソケット",
        0o020000 => "キャラクタデバイス",
        0o060000 => "ブロックデバイス",
        _ => "不明",
    }
}

/// uid の名前（分からなければ番号）。
pub fn user_name(uid: u32) -> String {
    static USERS: OnceLock<HashMap<u32, String>> = OnceLock::new();
    let map = USERS.get_or_init(|| parse_id_file(&std::fs::read_to_string("/etc/passwd").unwrap_or_default()));
    map.get(&uid).cloned().unwrap_or_else(|| uid.to_string())
}

/// gid の名前（分からなければ番号）。
pub fn group_name(gid: u32) -> String {
    static GROUPS: OnceLock<HashMap<u32, String>> = OnceLock::new();
    let map = GROUPS.get_or_init(|| parse_id_file(&std::fs::read_to_string("/etc/group").unwrap_or_default()));
    map.get(&gid).cloned().unwrap_or_else(|| gid.to_string())
}

/// /etc/passwd・/etc/group の形（名前:x:番号:…）から、番号 → 名前の表を作る。
fn parse_id_file(text: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let mut f = line.split(':');
        let (Some(name), Some(_), Some(id)) = (f.next(), f.next(), f.next()) else { continue };
        if let Ok(id) = id.parse() {
            map.entry(id).or_insert_with(|| name.to_string());
        }
    }
    map
}

/// 使い終わったメモリを OS に返す。glibc の malloc は、解放した分を次に使うために手元に残すので、
/// 検索のように一度に多く使ったあとは、ここで返さないと使用量が減らない。
pub fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            safe fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        malloc_trim(0);
    }
}

/// 大きな塊（256 KB 以上）は、いつも malloc の手元の領域とは別に取り、解放したらすぐ OS に返すようにする。
/// glibc は既定では、一度大きな塊を解放するとこの境目を上げてしまい、二度目の検索からは
/// 大きな塊も手元の領域に置かれて、使い終わっても使用量が減らなくなる。
///
/// # Safety
/// glibc の mallopt はスレッドに対して安全ではない（MT-Unsafe）。ほかのスレッドを立てる前、
/// main の始めに 1 回だけ呼ぶこと。
pub unsafe fn tune_malloc() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        const M_MMAP_THRESHOLD: std::ffi::c_int = -3;
        unsafe extern "C" {
            fn mallopt(param: std::ffi::c_int, value: std::ffi::c_int) -> std::ffi::c_int;
        }
        // SAFETY: 呼ぶ側が、ほかのスレッドがない時に呼ぶと約束している（関数の Safety を見よ）。
        unsafe {
            mallopt(M_MMAP_THRESHOLD, 256 * 1024);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perms() {
        assert_eq!(perm_string(0o755), "rwxr-xr-x");
        assert_eq!(perm_string(0o644), "rw-r--r--");
        assert_eq!(perm_string(0o4755), "rwsr-xr-x");
        assert_eq!(perm_string(0o2644), "rw-r-Sr--");
        assert_eq!(perm_string(0o1777), "rwxrwxrwt");
        assert_eq!(file_type_name(0o040755), "フォルダ");
        assert_eq!(file_type_name(0o100644), "ファイル");
    }

    #[test]
    fn proc_parsing() {
        assert_eq!(parse_pss("Rss:  2000 kB\nPss:   1234 kB\nPss_Dirty: 5 kB\n"), Some(1234 * 1024));
        assert!(parse_statm_private("100 50 20 1 0 30 0").unwrap() >= 30 * 4096);
        let stat = "42 (a b) c) S 1 2 3 4 5 6 7 8 9 10 250 50 0 0 20 0";
        assert_eq!(parse_cpu_ticks(stat), Some(300));
        // 本物も読める。
        let mut u = Usage::new();
        assert!(u.rss > 0);
        u.tick();
    }

    #[test]
    fn ids() {
        let m = parse_id_file("root:x:0:0:root:/root:/bin/bash\nbad line\nwheel:x:10:\n");
        assert_eq!(m[&0], "root");
        assert_eq!(m[&10], "wheel");
        assert_eq!(user_name(0), "root");
    }
}
