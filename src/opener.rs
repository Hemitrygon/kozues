//! ファイルを開くアプリの候補（Enter で出す選ぶ窓）と、起動。
//!
//! - 既定のアプリ（xdg-open）
//! - 端末のエディタ（nano・vim・nvim・micro・emacs）：文字のファイルのときだけ。画面をいったん閉じて開く
//! - VS Code（`code` があれば。文字のファイルのとき）
//! - そのファイルの種類（MIME）に登録されているアプリ（.desktop。画像・動画などのアプリ）

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub enum How {
    /// xdg-open に任せる。
    Default,
    /// 端末の中で動かして、終わるまで待つ（引数の最後にファイル）。
    Terminal(Vec<String>),
    /// 別の窓で動かす（引数はファイルを入れた形）。
    Gui(Vec<String>),
}

#[derive(Clone, Debug)]
pub struct Choice {
    pub name: String,
    pub how: How,
}

impl Choice {
    /// 一覧に出す説明（端末 / アプリ と、コマンド）。
    pub fn detail(&self) -> String {
        match &self.how {
            How::Default => "xdg-open".into(),
            How::Terminal(a) => format!("端末 · {}", a.join(" ")),
            How::Gui(a) => format!("アプリ · {}", a.first().map(|s| basename(s)).unwrap_or_default()),
        }
    }
}

/// 端末のエディタ（表示の名前, コマンド）。入っている物だけ出す。
const TERMINAL_EDITORS: &[(&str, &[&str])] = &[
    ("nano", &["nano"]),
    ("Vim", &["vim"]),
    ("Neovim", &["nvim"]),
    ("micro", &["micro"]),
    ("Emacs（端末）", &["emacs", "-nw"]),
];

/// `path` を開く候補。`view_only`（root 権限）のときは、端末で読み取りのみの less だけ。
pub fn choices(path: &Path, view_only: bool) -> Vec<Choice> {
    let text = is_text(path);
    if view_only {
        return if text && in_path("less") {
            vec![Choice { name: "less（読み取りのみ）".into(), how: How::Terminal(vec!["less".into()]) }]
        } else {
            Vec::new()
        };
    }
    let mut out = vec![Choice { name: "既定のアプリ".into(), how: How::Default }];
    let mut seen: HashSet<String> = HashSet::new();
    if text {
        for (name, cmd) in TERMINAL_EDITORS {
            if in_path(cmd[0]) {
                seen.insert(cmd[0].to_string());
                out.push(Choice { name: (*name).into(), how: How::Terminal(cmd.iter().map(|s| s.to_string()).collect()) });
            }
        }
        if in_path("code") {
            seen.insert("code".into());
            out.push(Choice { name: "VS Code".into(), how: How::Gui(vec!["code".into(), path.to_string_lossy().into_owned()]) });
        }
    }
    let mime = mime_type(path);
    let mut mimes = vec![mime.clone()];
    if text && mime != "text/plain" {
        mimes.push("text/plain".into());
    }
    let mut gui: Vec<Choice> = Vec::new();
    let mut names: HashSet<String> = out.iter().map(|c| c.name.clone()).collect();
    for id in desktop_ids(&mimes) {
        let Some(app) = load_desktop(&id, path) else { continue };
        let bin = match &app.how {
            How::Terminal(a) | How::Gui(a) => a.first().map(|b| basename(b)).unwrap_or_default(),
            How::Default => String::new(),
        };
        // 同じ物（同じコマンド・同じ名前）は 1 つだけ。
        if seen.contains(&bin) || !names.insert(app.name.clone()) {
            continue;
        }
        seen.insert(bin);
        gui.push(app);
    }
    gui.sort_by_key(|a| a.name.to_lowercase());
    out.extend(gui);
    out
}

/// GUI のアプリを、待たずに起動する（ゾンビを残さない）。
pub fn spawn_gui(args: &[String], dir: &Path) -> std::io::Result<()> {
    let (cmd, rest) = args.split_first().ok_or_else(|| std::io::Error::other("コマンドがありません"))?;
    let mut child = Command::new(cmd)
        .args(rest)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// 端末のエディタで開き、終わるまで待つ。画面の後片付けと立て直しは呼ぶ側が行う。
pub fn run_terminal(args: &[String], file: &Path) -> std::io::Result<()> {
    let (cmd, rest) = args.split_first().ok_or_else(|| std::io::Error::other("コマンドがありません"))?;
    let dir = file.parent().unwrap_or(Path::new("/"));
    // less の中からシェルを開く・エディタを呼ぶ・ファイルに書く、を止める（root 権限で読み取りのみのとき）。
    Command::new(cmd).args(rest).arg(file).current_dir(dir).env("LESSSECURE", "1").status()?;
    Ok(())
}

/// 文字のファイルか（先頭 8KB に、文字でない物がない。空のファイルも文字とみなす）。
fn is_text(path: &Path) -> bool {
    use std::io::Read;
    // 名前付きパイプなどを開くと止まるので、ふつうのファイルだけを読む。
    if !fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(f) = fs::File::open(path) else { return false };
    let mut buf = Vec::with_capacity(8192);
    if f.take(8192).read_to_end(&mut buf).is_err() {
        return false;
    }
    !crate::preview::is_binary(&buf)
}

fn in_path(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

fn basename(s: &str) -> String {
    s.rsplit('/').next().unwrap_or(s).to_string()
}

/// ファイルの種類（MIME）。xdg-mime に聞く。分からなければ空。
fn mime_type(path: &Path) -> String {
    Command::new("xdg-mime")
        .args(["query", "filetype"])
        .arg(path)
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// アプリの情報（.desktop）を置く場所（利用者 → システム → flatpak の順）。
fn app_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let mut dirs = vec![data_home.join("applications")];
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(sys.split(':').filter(|s| !s.is_empty()).map(|s| Path::new(s).join("applications")));
    dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    let mut seen = HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

/// `mimes` に登録されているアプリの id（mimeinfo.cache から）。
fn desktop_ids(mimes: &[String]) -> Vec<String> {
    let mut ids = Vec::new();
    for d in app_dirs() {
        let Ok(text) = fs::read_to_string(d.join("mimeinfo.cache")) else { continue };
        ids.extend(parse_mimeinfo(&text, mimes));
    }
    let mut seen = HashSet::new();
    ids.retain(|i| seen.insert(i.clone()));
    ids
}

fn parse_mimeinfo(text: &str, mimes: &[String]) -> Vec<String> {
    let mut ids = Vec::new();
    for line in text.lines() {
        let Some((m, list)) = line.split_once('=') else { continue };
        if mimes.iter().any(|x| x == m) {
            ids.extend(list.split(';').filter(|s| !s.is_empty()).map(String::from));
        }
    }
    ids
}

/// .desktop を探して読み、`path` を開く形にする。
fn load_desktop(id: &str, path: &Path) -> Option<Choice> {
    let text = app_dirs().into_iter().find_map(|d| fs::read_to_string(d.join(id)).ok())?;
    parse_desktop(&text, path)
}

fn parse_desktop(text: &str, path: &Path) -> Option<Choice> {
    let mut in_entry = false;
    let (mut name, mut name_ja, mut exec, mut terminal, mut hidden) = (None, None, None, false, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Name" => name = Some(v.trim().to_string()),
            "Name[ja]" => name_ja = Some(v.trim().to_string()),
            "Exec" => exec = Some(v.trim().to_string()),
            "Terminal" => terminal = v.trim() == "true",
            "Hidden" => hidden = v.trim() == "true",
            _ => {}
        }
    }
    if hidden {
        return None;
    }
    let args = exec_args(&exec?, path, !terminal)?;
    let name = name_ja.or(name)?;
    Some(Choice { name, how: if terminal { How::Terminal(args) } else { How::Gui(args) } })
}

/// Exec の行を引数に分ける。%f・%F・%u・%U はファイルに置き換え（`with_file` が false なら除く）、
/// ほかの % の記号は除く。ファイルの記号がなければ、最後に足す。
fn exec_args(exec: &str, path: &Path, with_file: bool) -> Option<Vec<String>> {
    let file = path.to_string_lossy().into_owned();
    let mut args = Vec::new();
    let mut placed = false;
    for tok in split_exec(exec) {
        match tok.as_str() {
            "%f" | "%F" | "%u" | "%U" => {
                if with_file {
                    args.push(file.clone());
                }
                placed = true;
            }
            "%i" | "%c" | "%k" => {}
            t => args.push(t.replace("%%", "%")),
        }
    }
    if !placed && with_file {
        args.push(file);
    }
    (!args.is_empty()).then_some(args)
}

/// 引用符を考えて空白で分ける。
fn split_exec(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut has = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                has = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            ' ' | '\t' if !quoted => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            _ => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec() {
        let p = Path::new("/tmp/a b.png");
        assert_eq!(exec_args("gwenview %U", p, true).unwrap(), vec!["gwenview", "/tmp/a b.png"]);
        assert_eq!(exec_args("\"/opt/my app/run\" --x %f", p, true).unwrap(), vec!["/opt/my app/run", "--x", "/tmp/a b.png"]);
        assert_eq!(exec_args("vlc --started-from-file", p, true).unwrap(), vec!["vlc", "--started-from-file", "/tmp/a b.png"]);
        assert_eq!(exec_args("app %i %c %k %F", p, true).unwrap(), vec!["app", "/tmp/a b.png"]);
        assert_eq!(exec_args("vim %F", p, false).unwrap(), vec!["vim"]);
    }

    #[test]
    fn desktop() {
        let t = "[Desktop Entry]\nName=Gwenview\nName[ja]=Gwenview 画像\nExec=gwenview %U\n[Desktop Action x]\nName=Other\nExec=nope\n";
        let c = parse_desktop(t, Path::new("/a.png")).unwrap();
        assert_eq!(c.name, "Gwenview 画像");
        assert_eq!(c.how, How::Gui(vec!["gwenview".into(), "/a.png".into()]));
        let t = "[Desktop Entry]\nName=Vim\nExec=vim %F\nTerminal=true\n";
        assert_eq!(parse_desktop(t, Path::new("/a")).unwrap().how, How::Terminal(vec!["vim".into()]));
        assert!(parse_desktop("[Desktop Entry]\nName=X\nExec=x\nHidden=true\n", Path::new("/a")).is_none());
    }

    #[test]
    fn mimeinfo() {
        let t = "[MIME Cache]\nimage/png=a.desktop;b.desktop;\nvideo/mp4=c.desktop;\n";
        assert_eq!(parse_mimeinfo(t, &["image/png".into()]), vec!["a.desktop", "b.desktop"]);
    }
}
