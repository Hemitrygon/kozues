//! starship 風の「場所の情報」（Git のブランチと状態・パッケージの版・言語の版）。
//! git や rustc を呼ぶので、裏のスレッドで調べる。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use crossbeam_channel::{unbounded, Receiver, Sender};

#[derive(Clone, Debug, Default)]
pub struct Context {
    pub git: Option<GitInfo>,
    /// パッケージの版（"v0.1.0" の形）。
    pub package: Option<String>,
    pub toolchains: Vec<Toolchain>,
}

#[derive(Clone, Debug)]
pub struct GitInfo {
    pub branch: String,
    /// `[` と `]` の中身（例: "!?⇡"）。空なら何も出さない。
    pub status: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    Node,
    Python,
    Go,
}

#[derive(Clone, Debug)]
pub struct Toolchain {
    pub lang: Lang,
    pub version: String,
}

pub struct PromptWorker {
    tx: Sender<PathBuf>,
    pub rx: Receiver<(PathBuf, Context)>,
}

impl PromptWorker {
    pub fn new() -> Self {
        let (req_tx, req_rx) = unbounded::<PathBuf>();
        let (res_tx, res_rx) = unbounded();
        thread::spawn(move || {
            let mut versions: HashMap<Lang, Option<String>> = HashMap::new();
            while let Ok(mut path) = req_rx.recv() {
                // たまった頼みは最後のものだけ調べる（カーソルを速く動かしたとき用）。
                while let Ok(p) = req_rx.try_recv() {
                    path = p;
                }
                let ctx = gather(&path, &mut versions);
                if res_tx.send((path, ctx)).is_err() {
                    break;
                }
            }
        });
        PromptWorker {
            tx: req_tx,
            rx: res_rx,
        }
    }

    pub fn request(&self, path: PathBuf) {
        let _ = self.tx.send(path);
    }
}

fn gather(dir: &Path, versions: &mut HashMap<Lang, Option<String>>) -> Context {
    let names: Vec<String> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let has = |n: &str| names.iter().any(|x| x == n);
    let has_ext = |exts: &[&str]| {
        names.iter().any(|x| {
            x.rsplit_once('.')
                .is_some_and(|(_, e)| exts.contains(&e))
        })
    };

    let mut langs = Vec::new();
    if has("Cargo.toml") || has_ext(&["rs"]) {
        langs.push(Lang::Rust);
    }
    if has("package.json") || has("node_modules") || has(".nvmrc") || has_ext(&["js", "mjs", "cjs", "ts", "mts", "cts"]) {
        langs.push(Lang::Node);
    }
    if has("pyproject.toml") || has("requirements.txt") || has("setup.py") || has(".python-version") || has_ext(&["py"]) {
        langs.push(Lang::Python);
    }
    if has("go.mod") || has_ext(&["go"]) {
        langs.push(Lang::Go);
    }
    let toolchains = langs
        .into_iter()
        .filter_map(|lang| {
            let v = versions
                .entry(lang)
                .or_insert_with(|| tool_version(lang))
                .clone()?;
            Some(Toolchain { lang, version: v })
        })
        .collect();

    Context {
        git: git_info(dir),
        package: package_version(dir, &names),
        toolchains,
    }
}

fn run(cmd: &str, args: &[&str], dir: &Path) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git_info(dir: &Path) -> Option<GitInfo> {
    // リポジトリの設定（.git/config）に、コマンドを動かしうる項目があれば git を呼ばない
    // （.git ごと配られた怪しいリポジトリに入っただけで、コマンドが動かないように）。
    if !repo_config_is_safe(dir) {
        return None;
    }
    let out = run("git", &["-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch", "--ignore-submodules=all"], dir)?;
    let stashed = run("git", &["-c", "core.fsmonitor=false", "rev-parse", "--verify", "--quiet", "refs/stash"], dir).is_some();
    Some(parse_git_status(&out, stashed))
}

/// `dir` から上へ .git を探し、その設定にコマンドを動かしうる項目（fsmonitor・フィルタ・
/// ほかの設定の読み込み・フックの置き場など）がないか。.git がなければ true。
fn repo_config_is_safe(dir: &Path) -> bool {
    let Some(git) = dir.ancestors().map(|d| d.join(".git")).find(|g| g.exists()) else { return true };
    // .git がファイル（worktree・submodule）なら、指している場所の config を読む。
    let git_dir = if git.is_file() {
        match fs::read_to_string(&git).ok().and_then(|t| t.strip_prefix("gitdir:").map(|p| p.trim().to_string())) {
            Some(p) => git.parent().unwrap_or(Path::new("/")).join(p),
            None => return false,
        }
    } else {
        git
    };
    match fs::read_to_string(git_dir.join("config")) {
        Ok(text) => config_text_is_safe(&text),
        Err(_) => true,
    }
}

fn config_text_is_safe(text: &str) -> bool {
    const RISKY: &[&str] = &["fsmonitor", "[filter", "[include", "hookspath", "sshcommand", "askpass", "[diff \"", "textconv", "pager", "editor"];
    let lower = text.to_lowercase();
    !RISKY.iter().any(|k| lower.contains(k))
}

/// `git status --porcelain=v2 --branch` を読む。記号と並びは starship の既定に合わせる。
pub fn parse_git_status(out: &str, stashed: bool) -> GitInfo {
    let mut branch = String::new();
    let (mut ahead, mut behind) = (0u32, 0u32);
    let (mut conflicted, mut deleted, mut renamed, mut modified, mut typechanged, mut staged, mut untracked) =
        (false, false, false, false, false, false, false);
    for line in out.lines() {
        if let Some(h) = line.strip_prefix("# branch.head ") {
            branch = if h == "(detached)" { "HEAD".into() } else { h.into() };
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            for part in ab.split_whitespace() {
                if let Some(n) = part.strip_prefix('+') {
                    ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix('-') {
                    behind = n.parse().unwrap_or(0);
                }
            }
        } else if line.starts_with("? ") {
            untracked = true;
        } else if line.starts_with("u ") {
            conflicted = true;
        } else if line.starts_with("1 ") || line.starts_with("2 ") {
            let mut xy = line[2..].chars();
            let Some(x) = xy.next() else { continue };
            let y = xy.next().unwrap_or('.');
            if line.starts_with("2 ") {
                renamed = true;
            }
            if x == 'D' || y == 'D' {
                deleted = true;
            }
            if y == 'M' {
                modified = true;
            }
            if x == 'T' || y == 'T' {
                typechanged = true;
            }
            if x != '.' && x != 'D' && x != 'R' {
                staged = true;
            }
        }
    }
    let mut s = String::new();
    for (on, sym) in [
        (conflicted, "="),
        (stashed, "$"),
        (deleted, "✘"),
        (renamed, "»"),
        (modified, "!"),
        (typechanged, ""),
        (staged, "+"),
        (untracked, "?"),
    ] {
        if on {
            s.push_str(sym);
        }
    }
    match (ahead > 0, behind > 0) {
        (true, true) => s.push('⇕'),
        (true, false) => s.push('⇡'),
        (false, true) => s.push('⇣'),
        _ => {}
    }
    GitInfo { branch, status: s }
}

fn package_version(dir: &Path, names: &[String]) -> Option<String> {
    let has = |n: &str| names.iter().any(|x| x == n);
    let v = if has("Cargo.toml") {
        toml_version(&fs::read_to_string(dir.join("Cargo.toml")).ok()?, "package")
    } else if has("package.json") {
        json_version(&fs::read_to_string(dir.join("package.json")).ok()?)
    } else if has("pyproject.toml") {
        let t = fs::read_to_string(dir.join("pyproject.toml")).ok()?;
        toml_version(&t, "project").or_else(|| toml_version(&t, "tool.poetry"))
    } else {
        None
    }?;
    Some(if v.starts_with('v') { v } else { format!("v{v}") })
}

/// `[section]` の中の `version = "..."` を拾う（簡単な読み方）。
fn toml_version(text: &str, section: &str) -> Option<String> {
    let header = format!("[{section}]");
    let mut inside = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            inside = t == header;
            continue;
        }
        if inside
            && let Some(rest) = t.strip_prefix("version") {
                let rest = rest.trim_start();
                if let Some(v) = rest.strip_prefix('=') {
                    let v = v.trim().trim_matches('"').trim_matches('\'');
                    if !v.is_empty() && !v.starts_with('{') {
                        return Some(v.to_string());
                    }
                }
            }
    }
    None
}

fn json_version(text: &str) -> Option<String> {
    let i = text.find("\"version\"")?;
    let rest = &text[i + 9..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

fn tool_version(lang: Lang) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into());
    let (cmd, args): (&str, &[&str]) = match lang {
        Lang::Rust => ("rustc", &["--version"]),
        Lang::Node => ("node", &["--version"]),
        Lang::Python => ("python3", &["--version"]),
        Lang::Go => ("go", &["version"]),
    };
    let out = run(cmd, args, &home)?;
    // 最初に出てくる「数字で始まる語」を版とみなす。
    let v = out
        .split_whitespace()
        .map(|w| w.trim_start_matches('v').trim_start_matches("go"))
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    Some(format!("v{v}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risky_config() {
        assert!(config_text_is_safe("[core]\n\tbare = false\n[remote \"origin\"]\n\turl = x\n"));
        assert!(!config_text_is_safe("[core]\n\tfsmonitor = ./evil.sh\n"));
        assert!(!config_text_is_safe("[filter \"lfs\"]\n\tclean = x\n"));
        assert!(!config_text_is_safe("[include]\n\tpath = ../x\n"));
        assert!(!config_text_is_safe("[core]\n\thooksPath = h\n"));
    }

    #[test]
    fn git_status() {
        let out = "# branch.oid abc\n# branch.head master\n# branch.ab +2 -0\n1 .M N... 1 1 1 a b f\n? new.txt\n";
        let g = parse_git_status(out, false);
        assert_eq!(g.branch, "master");
        assert_eq!(g.status, "!?⇡");
        let g = parse_git_status("# branch.head main\n1 A. N... a\n", true);
        assert_eq!(g.status, "$+");
    }

    #[test]
    fn versions() {
        let t = "[package]\nname = \"x\"\nversion = \"0.1.0\"\n[dependencies]\nversion = \"9\"\n";
        assert_eq!(toml_version(t, "package").as_deref(), Some("0.1.0"));
        assert_eq!(json_version("{\"name\":\"a\", \"version\": \"1.2.3\"}").as_deref(), Some("1.2.3"));
    }
}
