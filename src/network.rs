//! ネットワーク（Dolphin の「ネットワーク」にあたる物）。
//! - 保存した接続先：Dolphin の「ネットワークフォルダ」と同じ置き場（~/.local/share/remoteview/*.desktop）を読み書きする。
//! - 見つかったサーバー：`avahi-browse` で、同じネットワークの SMB・SFTP・WebDAV・FTP を探す。
//! - マウントしている物：/proc/mounts の cifs・nfs・sshfs など。
//! - 接続：KDE の kio-fuse（D-Bus の `org.kde.KIOFuse.VFS.mountUrl`）で URL をフォルダとして見えるようにする。
//!   パスワードが要るときは、KDE の窓が出る（Dolphin と同じ仕組み）。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// 接続できる URL の種類（kio-fuse が扱える KIO のもののうち、ネットワークの物）。
const SCHEMES: &[&str] = &["smb", "sftp", "fish", "ftp", "ftps", "webdav", "webdavs", "dav", "davs", "nfs"];

/// 一覧の 1 行。
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub name: String,
    pub kind: PlaceKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlaceKind {
    /// 保存した接続先（URL, 保存しているファイル）。
    Saved { url: String, file: PathBuf },
    /// 同じネットワークで見つかったサーバー（URL, 種類の名前）。
    Found { url: String, service: &'static str },
    /// もうマウントしている（場所, ファイルシステムの種類, 元）。
    Mounted { at: PathBuf, fstype: String, source: String },
}

// ── URL ─────────────────────────────────────────

/// 入力された URL を確かめる。よければ前後の空白を除いた URL を返す。
pub fn check_url(s: &str) -> Result<String, &'static str> {
    let s = s.trim();
    if s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL に空白や制御文字は使えません");
    }
    let Some((scheme, rest)) = s.split_once("://") else {
        return Err("smb://サーバー/共有 のように書いてください");
    };
    if !SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
        return Err("使える種類は smb・sftp・fish・ftp・ftps・webdav・webdavs・nfs です");
    }
    if host_only(authority(rest)).is_empty() {
        return Err("サーバーの名前がありません");
    }
    // パスワードは URL に入れさせない（コマンドの引数は、同じ PC のほかの利用者からも見えるため）。
    // パスワードは、接続のときに出る KDE の窓で入れる。
    if has_password(rest) {
        return Err("パスワードは URL に書かず、接続のときの窓で入力してください");
    }
    Ok(s.to_string())
}

/// `://` の後ろを、利用者とサーバーの部分（`user:pass@host:port`）と、残り（`/path?…#…`）に分ける。
fn split_auth(rest: &str) -> (&str, &str) {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest.split_at(end)
}

/// 利用者とサーバーの部分から、利用者を除いた `host:port`。
fn authority(rest: &str) -> &str {
    let (auth, _) = split_auth(rest);
    auth.rsplit('@').next().unwrap_or("")
}

/// `host:port` から番号を除いたサーバーの名前（`[::1]:22` の形も）。
fn host_only(hp: &str) -> &str {
    if let Some(v6) = hp.strip_prefix('[') {
        return v6.split(']').next().unwrap_or("");
    }
    hp.split(':').next().unwrap_or("")
}

/// `user:pass@host/…` のように、利用者の名前のあとにパスワードがあるか。
fn has_password(rest: &str) -> bool {
    let (auth, _) = split_auth(rest);
    auth.rsplit_once('@').is_some_and(|(user, _)| user.contains(':'))
}

/// 保存・表示用に、URL からパスワードを外す（`user:pass@` → `user@`）。
pub fn strip_password(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    let (auth, path) = split_auth(rest);
    match auth.rsplit_once('@') {
        Some((user, host)) => {
            let user = user.split(':').next().unwrap_or("");
            format!("{scheme}://{user}@{host}{path}")
        }
        None => url.to_string(),
    }
}

/// 一覧に出す名前（`サーバー/共有` の形。パスワードは出さない）。
pub fn short_name(url: &str) -> String {
    let u = strip_password(url);
    let rest = u.split_once("://").map(|(_, r)| r).unwrap_or(&u);
    let (auth, path) = split_auth(rest);
    let host = auth.rsplit('@').next().unwrap_or(auth);
    format!("{host}{path}").trim_end_matches('/').to_string()
}

// ── 保存した接続先（Dolphin の ネットワークフォルダ）────────────────

/// 保存の置き場（$XDG_DATA_HOME/remoteview、なければ ~/.local/share/remoteview）。
pub fn saved_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into()).join(".local/share")
        });
    base.join("remoteview")
}

/// 保存した接続先を読む（名前の順）。読めない・URL がおかしいファイルは飛ばす。
pub fn load_saved(dir: &Path) -> Vec<Place> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<Place> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "desktop"))
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let file = e.path();
            // 大きすぎるファイルは読まない（ここに置かれるのは数行の物だけ）。
            if e.metadata().map(|m| m.len()).unwrap_or(0) > 64 * 1024 {
                return None;
            }
            let text = std::fs::read_to_string(&file).ok()?;
            let (name, url) = parse_desktop(&text)?;
            let url = check_url(&url).ok()?;
            Some(Place { name, kind: PlaceKind::Saved { url, file } })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// `.desktop` の `[Desktop Entry]` から、名前と URL を読む。
pub fn parse_desktop(text: &str) -> Option<(String, String)> {
    let mut in_entry = false;
    let (mut name, mut url) = (None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(v) = line.strip_prefix("Name=") {
            name = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("URL=") {
            url = Some(v.to_string());
        }
    }
    let url = url?;
    let name: String = name.unwrap_or_default().chars().filter(|c| !c.is_control()).collect();
    let name = if name.is_empty() { short_name(&url) } else { name };
    Some((name, url))
}

/// 接続先を保存する（パスワードは保存しない）。保存したファイルを返す。
pub fn save(dir: &Path, url: &str) -> std::io::Result<PathBuf> {
    // 改行などが入ると .desktop に別の行を書けてしまうので、ここでも確かめる。
    if url.chars().any(char::is_control) {
        return Err(std::io::Error::other("URL に制御文字があります"));
    }
    let url = strip_password(url);
    let name = short_name(&url);
    std::fs::create_dir_all(dir)?;
    // ファイル名は、名前のうち英数字などだけを使う（「/」などを入れない）。
    let stem: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect();
    let stem = stem.trim_matches('.');
    let stem = if stem.is_empty() { "network" } else { stem };
    // ファイル名が長すぎないように（文字の途中で切らない）。
    let mut cut = stem.len().min(100);
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    let stem = &stem[..cut];
    let text = format!("[Desktop Entry]\nIcon=folder-remote\nName={name}\nType=Link\nURL={url}\n");
    for i in 1.. {
        let file = if i == 1 { dir.join(format!("{stem}.desktop")) } else { dir.join(format!("{stem}_{i}.desktop")) };
        // 同じ名前があれば上書きせず、番号を付ける。
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&file) {
            Ok(mut f) => {
                use std::io::Write;
                f.write_all(text.as_bytes())?;
                return Ok(file);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// 保存した接続先を消す（置き場の中の `.desktop` だけ）。
pub fn remove_saved(dir: &Path, file: &Path) -> std::io::Result<()> {
    let ok = file.parent() == Some(dir) && file.extension().is_some_and(|x| x == "desktop");
    if !ok {
        return Err(std::io::Error::other("保存の置き場の外です"));
    }
    std::fs::remove_file(file)
}

// ── マウントしている物 ──────────────────────────────

/// ネットワークのファイルシステムの種類。
fn is_network_fs(fstype: &str) -> bool {
    matches!(fstype, "cifs" | "smb3" | "smbfs" | "nfs" | "nfs4" | "davfs" | "ncpfs" | "afs" | "9p")
        || matches!(fstype, "fuse.sshfs" | "fuse.rclone" | "fuse.davfs2" | "fuse.curlftpfs" | "fuse.s3fs")
}

/// /proc/mounts から、ネットワークの物を読む。
pub fn mounted() -> Vec<Place> {
    std::fs::read_to_string("/proc/mounts").map(|t| parse_mounts(&t)).unwrap_or_default()
}

pub fn parse_mounts(text: &str) -> Vec<Place> {
    text.lines()
        .filter_map(|line| {
            let mut f = line.split(' ');
            let source = unescape_mount(f.next()?);
            let at = PathBuf::from(unescape_mount(f.next()?));
            let fstype = f.next()?.to_string();
            if !is_network_fs(&fstype) {
                return None;
            }
            let name = source.chars().filter(|c| !c.is_control()).collect();
            Some(Place { name, kind: PlaceKind::Mounted { at, fstype, source } })
        })
        .collect()
}

/// /proc/mounts の `\040`（8 進数）を元の文字に戻す。
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 4 <= b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            let v = (b[i + 1] - b'0') as u32 * 64 + (b[i + 2] - b'0') as u32 * 8 + (b[i + 3] - b'0') as u32;
            if v <= 255 {
                out.push(v as u8);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ── 同じネットワークのサーバーを探す（avahi）──────────────────

/// 探すサービスの種類と、URL の種類・表示の名前。
const SERVICES: &[(&str, &str, &str)] = &[
    ("_smb._tcp", "smb", "SMB"),
    ("_sftp-ssh._tcp", "sftp", "SFTP"),
    ("_webdav._tcp", "webdav", "WebDAV"),
    ("_webdavs._tcp", "webdavs", "WebDAV"),
    ("_ftp._tcp", "ftp", "FTP"),
];

/// `avahi-browse` で探す（最大でおよそ `wait` 待つ）。入っていなければ空。
pub fn discover(wait: Duration) -> Vec<Place> {
    // 種類ごとに子を立てて、同時に探す（-a は関係のない種類まで集めて遅いので使わない）。
    let mut children = Vec::new();
    for (svc, _, _) in SERVICES {
        let child = Command::new("avahi-browse")
            .args(["-t", "-p", "-r", svc])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(c) = child {
            children.push(c);
        }
    }
    // 出力は子ごとのスレッドで先に吸い上げる（親が待っている間にパイプが詰まって止まらないように）。
    let readers: Vec<_> = children
        .iter_mut()
        .map(|c| {
            let out = c.stdout.take();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut buf = Vec::new();
                if let Some(out) = out {
                    let _ = out.take(1 << 20).read_to_end(&mut buf);
                }
                buf
            })
        })
        .collect();
    let deadline = std::time::Instant::now() + wait;
    for c in &mut children {
        // 決めた時間を過ぎたら止める（ネットワークの具合で返ってこないことがある）。
        loop {
            match c.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = c.kill();
                    let _ = c.wait();
                    break;
                }
            }
        }
    }
    let mut text = String::new();
    for r in readers {
        if let Ok(buf) = r.join() {
            text.push_str(&String::from_utf8_lossy(&buf));
            // 途中で止めた子の最後の行が、次の子の行とつながらないように。
            text.push('\n');
        }
    }
    parse_avahi(&text)
}

/// `avahi-browse -p -r` の出力（`=;eth0;IPv4;名前;_smb._tcp;local;nas.local;192.168.1.2;445;…`）を読む。
/// 同じサーバー・同じ種類は 1 つにまとめる。
pub fn parse_avahi(text: &str) -> Vec<Place> {
    let mut v: Vec<Place> = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split(';').collect();
        if f.len() < 9 || f[0] != "=" {
            continue;
        }
        let Some((_, scheme, service)) = SERVICES.iter().find(|(s, _, _)| *s == f[4]) else { continue };
        let name = unescape_avahi(f[3]);
        let host = f[6];
        let port: u16 = match f[8].parse() {
            Ok(p) => p,
            Err(_) => continue,
        };
        // ネットワークから来た名前なので、サーバー名に使える文字だけを受け付ける（URL に別の物を混ぜられないように）。
        let host_ok = !host.is_empty()
            && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            && !host.starts_with(['-', '.'])
            && !host.contains("..");
        if !host_ok || port == 0 {
            continue;
        }
        let default_port = match *scheme {
            "smb" => 445,
            "sftp" => 22,
            "webdav" => 80,
            "webdavs" => 443,
            "ftp" => 21,
            _ => 0,
        };
        let url = if port == default_port || *scheme == "smb" {
            format!("{scheme}://{host}/")
        } else {
            format!("{scheme}://{host}:{port}/")
        };
        let place = Place { name: name.chars().filter(|c| !c.is_control()).collect(), kind: PlaceKind::Found { url, service } };
        if !v.contains(&place) {
            v.push(place);
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// avahi の名前の `\032`（10 進数）を元の文字に戻す。
fn unescape_avahi(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 4 <= b.len() && b[i + 1..i + 4].iter().all(u8::is_ascii_digit) {
            let v = (b[i + 1] - b'0') as u32 * 100 + (b[i + 2] - b'0') as u32 * 10 + (b[i + 3] - b'0') as u32;
            if v <= 255 {
                out.push(v as u8);
                i += 4;
                continue;
            }
        }
        if b[i] == b'\\' && i + 1 < b.len() {
            out.push(b[i + 1]);
            i += 2;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ── 接続（kio-fuse）──────────────────────────────

/// URL を kio-fuse でマウントし、見えるようになった場所を返す。終わるまで待つ（裏のスレッドで呼ぶ）。
pub fn connect(url: &str) -> Result<PathBuf, String> {
    let url = check_url(url).map_err(str::to_string)?;
    let out = Command::new("busctl")
        .args(["--user", "--json=short", "--timeout=120", "call", "org.kde.KIOFuse", "/org/kde/KIOFuse", "org.kde.KIOFuse.VFS", "mountUrl", "s"])
        .arg(&url)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("busctl を動かせません: {e}"))?;
    if !out.status.success() {
        return Err(error_text(&String::from_utf8_lossy(&out.stderr)));
    }
    let path = parse_reply(&String::from_utf8_lossy(&out.stdout)).ok_or("kio-fuse の返事を読めません")?;
    if !path.is_absolute() || !path.is_dir() {
        return Err(format!("開けません: {}", path.display()));
    }
    Ok(path)
}

/// busctl の `{"type":"s","data":["/run/user/…"]}` から場所を取り出す。
pub fn parse_reply(text: &str) -> Option<PathBuf> {
    let v: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    let s = v.get("data")?.get(0)?.as_str()?;
    Some(PathBuf::from(s))
}

/// 失敗したときの理由。kio-fuse の文は文字化けしていることがあるので、そのときは空（理由を出さない）。
pub fn error_text(stderr: &str) -> String {
    let s = stderr.trim();
    let s = s.strip_prefix("Call failed: ").unwrap_or(s);
    if s.contains("org.kde.KIOFuse") && (s.contains("not provided") || s.contains("ServiceUnknown") || s.contains("not activatable")) {
        return "kio-fuse がありません（KDE の kio-fuse を入れてください）".into();
    }
    // 「KIOFuse failed to mount URL: 理由」の理由だけ。
    let reason = s.rsplit_once(": ").map(|(_, r)| r).unwrap_or(s);
    let garbled = reason.chars().any(|c| ('\u{80}'..='\u{ff}').contains(&c));
    if garbled { String::new() } else { reason.chars().filter(|c| !c.is_control()).take(120).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_check() {
        assert_eq!(check_url(" smb://nas/share ").unwrap(), "smb://nas/share");
        assert!(check_url("sftp://user@host:2222/home").is_ok());
        assert!(check_url("file:///etc").is_err());
        assert!(check_url("http://x").is_err());
        assert!(check_url("smb://").is_err());
        assert!(check_url("smb://user@/x").is_err());
        assert!(check_url("smb://a b/c").is_err());
        assert!(check_url("smb://a\x1b[31m/c").is_err());
        assert!(check_url("nas/share").is_err());
        assert!(check_url("smb://u:p@nas/share").is_err(), "パスワード入りは受け付けない");
        assert!(check_url("sftp://u@host:22/a@b").is_ok());
        assert!(check_url("smb://?foo").is_err());
        assert!(check_url("smb://:445/share").is_err());
        assert!(check_url("webdav://host?email=a@b").is_ok());
        assert!(check_url("sftp://[::1]:22/x").is_ok());
    }

    #[test]
    fn password() {
        assert_eq!(strip_password("smb://u:p@nas/s"), "smb://u@nas/s");
        assert_eq!(strip_password("smb://nas/s"), "smb://nas/s");
        assert_eq!(strip_password("sftp://u:p@h"), "sftp://u@h");
        assert_eq!(short_name("smb://u:p@nas/share/"), "nas/share");
        assert_eq!(short_name("sftp://h:22/"), "h:22");
        assert_eq!(short_name("sftp://nas/home/user@domain/docs"), "nas/home/user@domain/docs");
        assert_eq!(strip_password("webdav://u:p@example.com?a@b"), "webdav://u@example.com?a@b");
        assert_eq!(strip_password("sftp://nas/home/a:b@c"), "sftp://nas/home/a:b@c");
    }

    #[test]
    fn desktop() {
        let t = "[Desktop Entry]\nIcon=folder-remote\nName=家の NAS\nType=Link\nURL=smb://nas/share\n";
        assert_eq!(parse_desktop(t), Some(("家の NAS".into(), "smb://nas/share".into())));
        assert_eq!(parse_desktop("[Other]\nURL=smb://x/\n"), None);
        assert_eq!(parse_desktop("[Desktop Entry]\nName=a\x1b[31mb\nURL=smb://x/\n").unwrap().0, "a[31mb");
        assert_eq!(parse_desktop("[Desktop Entry]\nURL=smb://x/y\n"), Some(("x/y".into(), "smb://x/y".into())));
    }

    #[test]
    fn save_and_remove() {
        let d = std::env::temp_dir().join(format!("kz-net-{}", std::process::id()));
        // check_url を通らない物が来ても、パスワードは保存しない。
        let f1 = save(&d, "smb://u:secret@nas/share").unwrap();
        let f2 = save(&d, "smb://nas/share").unwrap();
        assert_ne!(f1, f2, "同じ名前は上書きしない");
        let text = std::fs::read_to_string(&f1).unwrap();
        assert!(!text.contains("secret"), "パスワードは保存しない");
        let list = load_saved(&d);
        assert_eq!(list.len(), 2);
        assert!(remove_saved(&d, Path::new("/etc/passwd")).is_err());
        assert!(save(&d, "smb://x/a\nURL=smb://evil/").is_err(), "改行で行を足せない");
        let long = format!("smb://nas/{}", "共".repeat(200));
        assert!(save(&d, &long).is_ok(), "長い名前でも保存できる");
        std::fs::remove_dir_all(&d).ok();
        let f1 = save(&d, "smb://u:secret@nas/share").unwrap();
        save(&d, "smb://nas/share").unwrap();
        remove_saved(&d, &f1).unwrap();
        assert_eq!(load_saved(&d).len(), 1);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn mounts() {
        let t = "/dev/sda1 / ext4 rw 0 0\n//nas/my\\040share /mnt/nas\\040x cifs rw 0 0\nu@h:/ /home/u/h fuse.sshfs rw 0 0\nportal /run/user/1000/doc fuse.portal rw 0 0\n";
        let v = parse_mounts(t);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "//nas/my share");
        assert!(matches!(&v[0].kind, PlaceKind::Mounted { at, .. } if at == Path::new("/mnt/nas x")));
    }

    #[test]
    fn avahi() {
        let t = "+;eth0;IPv4;NAS;_smb._tcp;local\n\
                 =;eth0;IPv4;My\\032NAS;_smb._tcp;local;nas.local;192.168.1.2;445;\n\
                 =;eth0;IPv6;My\\032NAS;_smb._tcp;local;nas.local;fe80::1;445;\n\
                 =;eth0;IPv4;pi;_sftp-ssh._tcp;local;pi.local;192.168.1.3;2222;\n\
                 =;eth0;IPv4;bad;_smb._tcp;local;evil@x/y;192.168.1.4;445;\n\
                 =;eth0;IPv4;dash;_smb._tcp;local;-oProxy;192.168.1.5;445;\n\
                 =;eth0;IPv4;dot;_smb._tcp;local;..;192.168.1.6;445;\n\
                 =;eth0;IPv4;zero;_sftp-ssh._tcp;local;z.local;192.168.1.7;0;\n";
        let v = parse_avahi(t);
        assert_eq!(v.len(), 2, "{v:?}");
        assert_eq!(v[0].name, "My NAS");
        assert!(matches!(&v[0].kind, PlaceKind::Found { url, .. } if url == "smb://nas.local/"));
        assert!(matches!(&v[1].kind, PlaceKind::Found { url, .. } if url == "sftp://pi.local:2222/"));
    }

    #[test]
    fn reply_and_errors() {
        assert_eq!(parse_reply("{\"type\":\"s\",\"data\":[\"/run/user/1/kio-fuse-a/smb/nas\"]}\n"), Some(PathBuf::from("/run/user/1/kio-fuse-a/smb/nas")));
        assert_eq!(parse_reply("garbage"), None);
        assert_eq!(error_text("Call failed: KIOFuse failed to mount sftp://h/t: å¥å/åºå"), "");
        assert_eq!(error_text("Call failed: KIOFuse failed to mount smb://h/: Access denied"), "Access denied");
    }
}
