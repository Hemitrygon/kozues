//! 設定ファイル（~/.config/kozues/config.toml）とブックマーク（bookmarks.txt）。
//! 設定ファイルがなければ、すべて既定の値で動く。

use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

use crate::sort::{SortKey, SortSpec};

/// 設定ファイルの例（README などに載せる用）。
pub const SAMPLE: &str = r#"# kozues の設定（~/.config/kozues/config.toml）
# 書かなかった項目は既定の値になる。

icons = "nerd"          # "nerd"（Nerd Font のアイコン）か "plain"（アイコンなし）
show_hidden = false     # 隠しファイルを最初から出すか
sort = "name"           # "name"・"size"・"modified"・"extension"
sort_reverse = false    # 逆順にするか
dirs_first = true       # フォルダを先に並べるか
show_keys = true        # 画面の下にキーの一覧を出すか
preview = false         # 右のプレビューを最初から出すか
follow_shell = true     # ターミナルから戻ったとき、ターミナルで最後にいた場所へツリーを移すか
show_usage = true       # 上の帯の右に、このソフトのメモリと CPU の使用量を出すか
"#;

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub icons: String,
    pub show_hidden: bool,
    pub sort: String,
    pub sort_reverse: bool,
    pub dirs_first: bool,
    pub show_keys: bool,
    pub preview: bool,
    pub follow_shell: bool,
    pub show_usage: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            icons: "nerd".into(),
            show_hidden: false,
            sort: "name".into(),
            sort_reverse: false,
            dirs_first: true,
            show_keys: true,
            preview: false,
            follow_shell: true,
            show_usage: true,
        }
    }
}

impl Config {
    /// 設定ファイルを読む。読めない・書き方が違うときは、既定の値とエラーの文を返す。
    pub fn load() -> (Config, Option<String>) {
        let path = config_dir().join("config.toml");
        let Ok(text) = fs::read_to_string(&path) else {
            return (Config::default(), None);
        };
        match toml::from_str::<Config>(&text) {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(format!("設定ファイルの書き方が違います: {}", e.message()))),
        }
    }

    pub fn sort_spec(&self) -> SortSpec {
        let key = match self.sort.as_str() {
            "size" => SortKey::Size,
            "modified" => SortKey::Modified,
            "extension" => SortKey::Extension,
            _ => SortKey::Name,
        };
        SortSpec { key, reverse: self.sort_reverse, dirs_first: self.dirs_first, deep: false }
    }
}

/// `--config-dir` で決めた設定の置き場（root 権限で開き直すとき、元の利用者の設定を使うため）。
static CONFIG_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_config_dir(dir: PathBuf) {
    let _ = CONFIG_DIR.set(dir);
}

/// 設定の置き場（`--config-dir`、$XDG_CONFIG_HOME/kozues、~/.config/kozues の順）。
pub fn config_dir() -> PathBuf {
    if let Some(d) = CONFIG_DIR.get() {
        return d.clone();
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into()).join(".config")
        });
    base.join("kozues")
}

/// ブックマークを読む（1 行に 1 つのパス）。
pub fn load_bookmarks() -> Vec<PathBuf> {
    fs::read_to_string(config_dir().join("bookmarks.txt"))
        .map(|t| t.lines().filter(|l| !l.trim().is_empty()).map(PathBuf::from).collect())
        .unwrap_or_default()
}

/// ブックマークを書く。
pub fn save_bookmarks(list: &[PathBuf]) -> std::io::Result<()> {
    let dir = config_dir();
    fs::create_dir_all(&dir)?;
    let text: String = list.iter().map(|p| format!("{}\n", p.display())).collect();
    fs::write(dir.join("bookmarks.txt"), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse() {
        let c: Config = toml::from_str("sort = \"modified\"\nshow_hidden = true\n").unwrap();
        assert!(c.show_hidden);
        assert_eq!(c.sort_spec().key, SortKey::Modified);
        assert!(c.dirs_first, "書かなかった項目は既定");
        assert!(toml::from_str::<Config>("nope = 1").is_err(), "知らない項目はエラー");
        let s: Config = toml::from_str(SAMPLE).unwrap();
        assert_eq!(s.icons, "nerd");
    }
}
