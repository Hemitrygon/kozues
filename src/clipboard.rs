//! 文字をデスクトップのクリップボードへ送る。
//! `wl-copy`（Wayland）・`xclip`（X11）・KDE の Klipper（D-Bus）の順に試し、どれも使えなければ
//! 端末の機能（OSC 52）で送る。

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `text` をクリップボードへ送り、使った方法の名前を返す。`commands` が false なら外のコマンドは使わない（root 権限のとき）。
pub fn copy(text: &str, commands: bool) -> &'static str {
    // SSH でつないでいて画面（DISPLAY・WAYLAND_DISPLAY）がないときは、手元の端末へ送る（相手の PC のクリップボードに入れない）。
    let remote = std::env::var_os("SSH_CONNECTION").is_some()
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none();
    if commands && !remote {
        if pipe_to("wl-copy", &[], text) {
            return "wl-copy";
        }
        if pipe_to("xclip", &["-selection", "clipboard"], text) {
            return "xclip";
        }
        if klipper(text) {
            return "Klipper";
        }
    }
    osc52(text);
    "端末"
}

/// 待つ長さの上限（応えない相手で画面を止めないように）。
const LIMIT: Duration = Duration::from_secs(2);

/// コマンドの標準入力へ書き込む。コマンドが無い・失敗した・時間内に終わらなければ false。
fn pipe_to(cmd: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    // 書き込みは別のスレッドで（相手が読まなくても、ここで止まらないように）。
    if let Some(mut stdin) = child.stdin.take() {
        let data = text.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return s.success(),
            Ok(None) if start.elapsed() < LIMIT => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn klipper(text: &str) -> bool {
    // 「--」のあとは全て引数（「-」で始まる文でもオプションと取られない）。
    crate::shell::output_within(
        Command::new("busctl").args(["--user", "--timeout=2", "call", "--", "org.kde.klipper", "/klipper", "org.kde.klipper.klipper", "setClipboardContents", "s", text]),
        LIMIT,
    )
    .is_some_and(|o| o.status.success())
}

/// 端末に OSC 52 を送る（対応している端末なら、端末がクリップボードへ入れる）。
fn osc52(text: &str) {
    // 端末が受け取れる長さには上限があるので、長すぎる物は送らない。
    if text.len() > 64 * 1024 {
        return;
    }
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let _ = out.flush();
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64("あ".as_bytes()), "44GC");
    }
}
