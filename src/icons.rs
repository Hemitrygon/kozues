//! アイコン。Nerd Font 用と、Nerd Font なしの 2 通り。

use crate::tree::{Kind, Node};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconSet {
    Nerd,
    Plain,
}

impl IconSet {
    /// 名前の前に付ける記号（幅 2 文字ぶん。後ろの空白を含む）。
    /// Plain のときは、ファイルには何も付けない。
    pub fn icon(self, node: &Node) -> &'static str {
        match self {
            IconSet::Plain => "",
            IconSet::Nerd => nerd_icon(node),
        }
    }
}

fn nerd_icon(node: &Node) -> &'static str {
    match node.kind {
        Kind::Dir | Kind::Symlink { to_dir: true } => {
            if node.expanded {
                "\u{f07c} "
            } else {
                "\u{f07b} "
            }
        }
        Kind::Symlink { to_dir: false } => "\u{f481} ",
        Kind::Other => "\u{f15b} ",
        Kind::File => {
            let lower = node.name.to_lowercase();
            match lower.as_str() {
                "cargo.toml" | "cargo.lock" => return "\u{e7a8} ",
                "makefile" | "dockerfile" => return "\u{e615} ",
                ".gitignore" | ".gitmodules" | ".gitattributes" => return "\u{e702} ",
                _ => {}
            }
            let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
            match ext {
                "rs" => "\u{e7a8} ",
                "py" => "\u{e606} ",
                "js" | "mjs" | "cjs" => "\u{e74e} ",
                "ts" | "tsx" => "\u{e628} ",
                "html" | "htm" => "\u{e736} ",
                "css" | "scss" => "\u{e749} ",
                "json" => "\u{e60b} ",
                "toml" | "yaml" | "yml" | "ini" | "conf" | "cfg" => "\u{e615} ",
                "md" | "markdown" => "\u{e73e} ",
                "sh" | "bash" | "zsh" | "fish" => "\u{f489} ",
                "c" | "h" => "\u{e61e} ",
                "cpp" | "hpp" | "cc" => "\u{e61d} ",
                "go" => "\u{e626} ",
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" => "\u{f1c5} ",
                "mp3" | "flac" | "wav" | "ogg" | "m4a" => "\u{f1c7} ",
                "mp4" | "mkv" | "webm" | "mov" | "avi" => "\u{f1c8} ",
                "zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" | "bz2" => "\u{f1c6} ",
                "pdf" => "\u{f1c1} ",
                "txt" | "log" => "\u{f15c} ",
                "lock" => "\u{f023} ",
                _ if node.exec => "\u{f489} ",
                _ => "\u{f15b} ",
            }
        }
    }
}
