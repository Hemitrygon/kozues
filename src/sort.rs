//! 並べ方。

use std::cmp::Ordering;

use crate::tree::{Node, NodeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Size,
    Modified,
    Extension,
}

impl SortKey {
    pub fn next(self) -> Self {
        match self {
            SortKey::Name => SortKey::Size,
            SortKey::Size => SortKey::Modified,
            SortKey::Modified => SortKey::Extension,
            SortKey::Extension => SortKey::Name,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SortSpec {
    pub key: SortKey,
    pub reverse: bool,
    pub dirs_first: bool,
    /// z・Z で並べたとき：フォルダを下の全ての階層の合計で比べる。s・S で普通の並べ方に戻る。
    pub deep: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        SortSpec {
            key: SortKey::Name,
            reverse: false,
            dirs_first: true,
            deep: false,
        }
    }
}

impl SortSpec {
    pub fn sort_ids(&self, ids: &mut [NodeId], nodes: &[Node]) {
        ids.sort_by(|&a, &b| self.compare(&nodes[a], &nodes[b]));
    }

    /// 今の並べ方を、向きの分かる言葉で（例「新しい順」「名前 A→Z」）。
    pub fn describe(&self) -> &'static str {
        if self.deep {
            return if self.reverse { "合計 小さい順" } else { "合計 大きい順" };
        }
        match (self.key, self.reverse) {
            (SortKey::Name, false) => "名前 A→Z",
            (SortKey::Name, true) => "名前 Z→A",
            (SortKey::Size, false) => "大きい順",
            (SortKey::Size, true) => "小さい順",
            (SortKey::Modified, false) => "新しい順",
            (SortKey::Modified, true) => "古い順",
            (SortKey::Extension, false) => "種類 A→Z",
            (SortKey::Extension, true) => "種類 Z→A",
        }
    }

    /// 大きさで並べるときの値。フォルダは、z・Z なら下の全ての階層の合計、普通なら 0。
    fn size_key(&self, n: &Node) -> u64 {
        match (n.is_dir_like(), self.deep) {
            (true, true) => n.deep_size.unwrap_or(0),
            (true, false) => 0,
            (false, _) => n.size,
        }
    }

    pub fn compare(&self, a: &Node, b: &Node) -> Ordering {
        if self.dirs_first {
            // フォルダを先にする決まりは、逆順にしても変えない。
            match (a.is_dir_like(), b.is_dir_like()) {
                (true, false) => return Ordering::Less,
                (false, true) => return Ordering::Greater,
                _ => {}
            }
        }
        let primary = match self.key {
            SortKey::Name => Ordering::Equal,
            // 大きい順を「昇順」の既定にする（目当ては大きいファイルのことが多い）。
            // z・Z のときは、フォルダを計算した合計で比べる（まだなら 0 とみなす）。
            // 普通のときは、フォルダ同士は名前の順。
            SortKey::Size => self.size_key(b).cmp(&self.size_key(a)),
            // 新しい順を既定にする。
            SortKey::Modified => b.modified.cmp(&a.modified),
            SortKey::Extension => cmp_icase(extension(&a.name), extension(&b.name)),
        };
        let ord = primary.then_with(|| natural_cmp(&a.name, &b.name));
        if self.reverse { ord.reverse() } else { ord }
    }
}


fn extension(name: &str) -> &str {
    let trimmed = name.trim_start_matches('.');
    trimmed.rsplit_once('.').map(|(_, e)| e).unwrap_or("")
}

/// 大文字・小文字を区別せずに比べる（文字列を作らない）。
fn cmp_icase(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase()));
    }
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}

/// 先頭の数字の並びと、その後ろに分ける。
fn split_digits(s: &str) -> (&str, &str) {
    let i = s.bytes().position(|c| !c.is_ascii_digit()).unwrap_or(s.len());
    s.split_at(i)
}

/// 数字の並びを数として比べる（file2 < file10）。大文字・小文字は区別しない。
/// 並べ替えで何十万回も呼ぶので、文字列を作らずに比べる。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut a = a.trim_start_matches('.');
    let mut b = b.trim_start_matches('.');
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return (!a.is_empty()).cmp(&!b.is_empty());
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (xs, ra) = split_digits(a);
            let (ys, rb) = split_digits(b);
            let xt = xs.trim_start_matches('0');
            let yt = ys.trim_start_matches('0');
            let ord = xt.len().cmp(&yt.len()).then_with(|| xt.cmp(yt));
            if ord != Ordering::Equal {
                return ord;
            }
            a = ra;
            b = rb;
            continue;
        }
        let ord = if x.is_ascii() && y.is_ascii() {
            x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase())
        } else {
            x.to_lowercase().cmp(y.to_lowercase())
        }
        .then_with(|| x.cmp(&y));
        if ord != Ordering::Equal {
            return ord;
        }
        a = &a[x.len_utf8()..];
        b = &b[y.len_utf8()..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("File", "apple"), Ordering::Greater);
        assert_eq!(natural_cmp("a", "B"), Ordering::Less);
        assert_eq!(natural_cmp(".zshrc", "bin"), Ordering::Greater);
        assert_eq!(natural_cmp("v007", "v7"), Ordering::Equal);
        assert_eq!(natural_cmp("あ2", "あ10"), Ordering::Less);
        assert_eq!(natural_cmp("a", "a1"), Ordering::Less);
        assert_eq!(natural_cmp("x10y", "x10z"), Ordering::Less);
    }

    #[test]
    fn ext() {
        assert_eq!(extension("a.tar.GZ"), "GZ");
        assert_eq!(cmp_icase("GZ", "gz"), Ordering::Equal);
        assert_eq!(cmp_icase("Ä", "ä"), Ordering::Equal);
        assert_eq!(extension(".bashrc"), "");
        assert_eq!(extension("Makefile"), "");
    }
}
