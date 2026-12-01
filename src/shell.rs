//! 外の世界とのやりとり：シェルを開く、ファイルを既定のアプリで開く。

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// `dir` でシェルを開き、抜けるまで待つ。画面の後片付けと立て直しは呼ぶ側が行う。
/// 戻り値は、シェルが最後にいた場所（分かれば）。シェルの作業場所を /proc から見ておく。
pub fn run_shell(dir: &Path) -> io::Result<Option<PathBuf>> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    // 入れ子を数えておく（プロンプトに出したいとき用）。
    let level: u32 = std::env::var("KOZUES_LEVEL")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    println!(
        "\x1b[2m── kozues: {} ・ exit で戻る ──\x1b[0m",
        printable(&dir.to_string_lossy())
    );
    let mut child = Command::new(shell)
        .current_dir(dir)
        .env("KOZUES_LEVEL", (level + 1).to_string())
        .spawn()?;
    let proc_cwd = PathBuf::from(format!("/proc/{}/cwd", child.id()));
    let mut last = None;
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if let Ok(p) = std::fs::read_link(&proc_cwd) {
            last = Some(p);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(last)
}

/// `dir` を root 権限（sudo）で開いた kozues を動かし、終わるまで待つ。
/// 画面の後片付けと立て直しは呼ぶ側が行う。`extra` は子に渡す引数（アイコンなど）。
/// sudo の `-H` で HOME を root のものにする（ゴミ箱などが利用者のフォルダに root の物を作らないように）。
/// 設定とブックマークは `--config-dir` で利用者のものを読む。戻り値は成功したか。
pub fn run_admin(dir: &Path, extra: &[String]) -> io::Result<bool> {
    let exe = std::env::current_exe()?;
    println!("\x1b[1;33m── kozues: root 権限で開きます。q で終了 ──\x1b[0m");
    let status = Command::new("sudo")
        .arg("-H")
        .arg("--")
        .arg(exe)
        .arg(dir)
        .arg("--config-dir")
        .arg(crate::config::config_dir())
        .args(extra)
        .status()?;
    Ok(status.success())
}

/// 端末へそのまま出す文字から、制御文字（端末への命令になりうる物）を「?」に置き換える。
/// 名前に仕込まれたエスケープシーケンスで、端末の設定やクリップボードを書き換えられないように。
pub fn printable(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// 既定のアプリで開く（待たない）。
pub fn open_default(path: &Path) -> io::Result<()> {
    let mut child = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // 終わったら片付ける（ゾンビを残さない）。
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// コマンドを動かして出力を受け取る。`limit` を過ぎても終わらなければ止めて None（応えない相手で画面を止めないように）。
pub fn output_within(cmd: &mut Command, limit: std::time::Duration) -> Option<std::process::Output> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(std::time::Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}
