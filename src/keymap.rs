//! キーと動きの対応。
//! 上下（t・d・↑・↓）は今いるフォルダの中を巡回する。上の階層へは Esc でだけ出る。
//! Ctrl の組み合わせは、端末によってほかのキーと同じ信号になるもの（Ctrl+H＝BS、
//! Ctrl+I＝Tab、Ctrl+M・Ctrl+J＝Enter、Ctrl+[＝Esc）があるので、Ctrl+C（終了）と
//! 入力欄の Ctrl+U（全消去）のほかは使わない。

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Up,
    Down,
    /// 戻る（親へ移り、親を畳む）。
    Back,
    PageUp,
    PageDown,
    Top,
    Bottom,
    Toggle,
    /// ディレクトリなら中へ入る。ファイルなら既定のアプリで開く。
    Open,
    /// 選んだフォルダを根に固定する。
    RootHere,
    RootUp,
    RootHome,
    CollapseAll,
    ToggleHidden,
    NextSortKey,
    ReverseSort,
    ToggleDirsFirst,
    Shell,
    /// 再読込（画面全体も描き直す）。
    Reload,
    /// 下のキー一覧の表示切り替え。
    ToggleKeys,
    /// フォルダの中を絞り込む。
    Filter,
    /// 下の階層まで探す。
    Search,
    TogglePreview,
    /// 印を付ける・外す。
    Mark,
    OpenTrash,
    Bookmarks,
    AddBookmark,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    /// 番号のタブへ（0 から数える）。
    GoTab(usize),
    /// 上下に分ける・分割を閉じる。
    ToggleSplit,
    /// 操作する区画を切り替える。
    SwitchPane,
    /// 選択を全て解除する。
    Unmark,
    /// 切り取りを全て解除する。
    Uncut,
    /// 選んだ物のパスをクリップボードへ（Y）。
    CopyPath,
    /// コピーした物を指すリンクを、今いるフォルダに作る（L）。
    PasteLink,
    /// 圧縮（C）。
    Compress,
    /// 展開（u）。
    Extract,
    /// ファイルの中身で探す（g）。
    Grep,
    Copy,
    Cut,
    Paste,
    Rename,
    NewFile,
    NewDir,
    Trash,
    Undo,
    /// 下の全ての階層の合計を計算して、大きい順（false）・小さい順（true）に並べる。
    DeepSize(bool),
    /// 詳しい情報の窓。
    Info,
    /// root 権限（sudo）で開く。
    Admin,
    /// プレビューを上・下へ（半ページ）。
    PreviewUp,
    PreviewDown,
    /// 外部ストレージ（USB メモリなど）を開く。
    External,
    /// デバイスの一覧。
    Devices,
    /// ネットワーク（保存した接続先・見つかったサーバー・マウントしている物）。
    Network,
    Quit,
}

/// 画面の下に並べるキーの一覧（分類ごと。画面では分類を横に並べ、中を縦に並べる）。
pub const HELP_GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "移動",
        &[
            ("t/↑", "上"),
            ("d/↓", "下"),
            ("Enter", "入る/開く"),
            ("Esc", "出る"),
            ("PgUp/Dn", "上へ/下へ"),
            ("Home/End", "先頭/末尾"),
            ("Space", "開く/閉じる"),
            (".", "固定"),
            ("BS", "固定を上へ"),
            ("~", "ホーム"),
            ("c", "全て閉じる"),
            ("e", "外部ストレージ"),
            ("E", "デバイス一覧"),
            ("N", "ネットワーク"),
        ],
    ),
    (
        "表示",
        &[
            ("/", "絞り込み"),
            ("F", "検索"),
            ("g", "中身で検索"),
            ("p", "プレビュー"),
            ("[ / ]", "プレビューを上へ/下へ"),
            ("h", "隠しファイル"),
            ("s", "ソート"),
            ("S", "逆順"),
            ("z/Z", "再帰的にサイズ計算"),
            ("f", "フォルダを先に"),
            ("r", "再読み込み"),
            ("i", "詳しい情報"),
        ],
    ),
    (
        "ファイル",
        &[
            ("m", "選択"),
            ("M", "選択を全て解除"),
            ("y", "コピー"),
            ("x", "切り取り"),
            ("X", "切り取りを全て解除"),
            ("v", "貼り付け"),
            ("L", "リンクとして貼り付け"),
            ("Y", "パスをコピー"),
            ("n", "名前の変更"),
            ("a", "新しいファイル"),
            ("A", "新しいフォルダ"),
            ("C", "圧縮"),
            ("u", "展開"),
            ("D/Del", "ゴミ箱へ"),
            ("U", "元に戻す"),
            ("G", "ゴミ箱"),
        ],
    ),
    (
        "その他",
        &[
            ("b", "ブックマーク"),
            ("B", "ブックマークに追加"),
            ("o", "新しいタブ"),
            ("w", "タブを閉じる"),
            ("Tab", "次のタブ"),
            ("1〜9", "タブへ"),
            ("_", "上下に分割"),
            ("%", "区画の切り替え"),
            ("T", "ターミナル"),
            ("R", "root 権限で開く"),
            ("?", "ヘルプ/閉じる"),
            ("q", "終了"),
        ],
    ),
];

/// 名前の入力中のキー。
pub const FOOTER_PROMPT: &[(&str, &str)] = &[
    ("Enter", "決定"),
    ("Esc", "やめる"),
    ("←/→", "カーソル"),
    ("BS", "1文字消す"),
    ("Ctrl+U", "全て消す"),
];

/// ゴミ箱の窓のキー。
pub const FOOTER_TRASH: &[(&str, &str)] = &[
    ("t/d ↑/↓", "選ぶ"),
    ("m", "選択"),
    ("A", "全て選択"),
    ("Enter", "戻す"),
    ("D/Del", "完全に削除"),
    ("Esc", "閉じる"),
];

/// 開くアプリの窓のキー。
pub const FOOTER_OPEN: &[(&str, &str)] = &[("t/d ↑/↓", "選ぶ"), ("Enter", "開く"), ("1〜9", "番号で開く"), ("Esc", "閉じる")];

/// デバイスの窓のキー。
pub const FOOTER_DEVICES: &[(&str, &str)] = &[("t/d ↑/↓", "選ぶ"), ("Enter", "開く"), ("u", "取り外す"), ("Esc", "閉じる")];

/// ネットワークの窓のキー。
pub const FOOTER_NETWORK: &[(&str, &str)] =
    &[("t/d ↑/↓", "選ぶ"), ("Enter", "接続"), ("a", "接続先を追加"), ("D/Del", "削除"), ("Esc", "閉じる")];

/// ブックマークの窓のキー。
pub const FOOTER_BOOKMARKS: &[(&str, &str)] =
    &[("t/d ↑/↓", "選ぶ"), ("Enter", "移動"), ("1〜9", "番号で移動"), ("D/Del", "削除"), ("Esc", "閉じる")];

/// 詳しい情報の窓のキー。
pub const FOOTER_INFO: &[(&str, &str)] = &[("Esc", "閉じる")];

/// 確認のときのキー。
pub const FOOTER_CONFIRM: &[(&str, &str)] = &[("Enter/y", "はい"), ("Esc/n", "やめる")];

/// 絞り込みの入力中のキー。
pub const FOOTER_FILTER: &[(&str, &str)] = &[
    ("↑/↓", "選ぶ"),
    ("Enter", "入る"),
    ("Esc", "やめる"),
    ("BS", "1文字消す"),
    ("Ctrl+U", "全て消す"),
];

/// 検索の窓の中のキー。
pub const FOOTER_SEARCH: &[(&str, &str)] = &[
    ("↑/↓", "選ぶ"),
    ("PgUp/Dn", "10件ずつ"),
    ("Enter", "移動"),
    ("Tab", "隠し/除外も探す"),
    ("BS", "1文字消す"),
    ("Ctrl+U", "全て消す"),
    ("Esc", "閉じる"),
];

/// 中身で検索の窓のキー。
pub const FOOTER_GREP: &[(&str, &str)] = &[
    ("↑/↓", "選ぶ"),
    ("PgUp/Dn", "10件ずつ"),
    ("Enter", "移動"),
    ("Tab", "隠し/除外も探す"),
    ("BS", "1文字消す"),
    ("Ctrl+U", "全て消す"),
    ("Esc", "閉じる"),
];

pub fn action_for(key: KeyEvent) -> Option<Action> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Some(Action::Quit),
            _ => None,
        };
    }
    let a = match key.code {
        KeyCode::Char('t') | KeyCode::Up => Action::Up,
        KeyCode::Char('d') | KeyCode::Down => Action::Down,
        KeyCode::Enter => Action::Open,
        KeyCode::Esc => Action::Back,
        KeyCode::PageUp => Action::PageUp,
        KeyCode::PageDown => Action::PageDown,
        KeyCode::Home => Action::Top,
        KeyCode::End => Action::Bottom,
        KeyCode::Char(' ') => Action::Toggle,
        KeyCode::Char('.') => Action::RootHere,
        KeyCode::Backspace | KeyCode::Char(',') => Action::RootUp,
        KeyCode::Char('~') => Action::RootHome,
        KeyCode::Char('c') => Action::CollapseAll,
        KeyCode::Char('h') => Action::ToggleHidden,
        KeyCode::Char('s') => Action::NextSortKey,
        KeyCode::Char('S') => Action::ReverseSort,
        KeyCode::Char('f') => Action::ToggleDirsFirst,
        KeyCode::Char('T') => Action::Shell,
        KeyCode::Char('r') => Action::Reload,
        KeyCode::Char('?') => Action::ToggleKeys,
        KeyCode::Char('/') => Action::Filter,
        KeyCode::Char('F') => Action::Search,
        KeyCode::Char('g') => Action::Grep,
        KeyCode::Char('p') => Action::TogglePreview,
        KeyCode::Char('m') => Action::Mark,
        KeyCode::Char('M') => Action::Unmark,
        KeyCode::Char('y') => Action::Copy,
        KeyCode::Char('x') => Action::Cut,
        KeyCode::Char('X') => Action::Uncut,
        KeyCode::Char('v') => Action::Paste,
        KeyCode::Char('n') => Action::Rename,
        KeyCode::Char('a') => Action::NewFile,
        KeyCode::Char('A') => Action::NewDir,
        KeyCode::Char('D') | KeyCode::Delete => Action::Trash,
        KeyCode::Char('U') => Action::Undo,
        KeyCode::Char('Y') => Action::CopyPath,
        KeyCode::Char('L') => Action::PasteLink,
        KeyCode::Char('C') => Action::Compress,
        KeyCode::Char('u') => Action::Extract,
        KeyCode::Char('z') => Action::DeepSize(false),
        KeyCode::Char('Z') => Action::DeepSize(true),
        KeyCode::Char('i') => Action::Info,
        KeyCode::Char('R') => Action::Admin,
        KeyCode::Char('[') => Action::PreviewUp,
        KeyCode::Char(']') => Action::PreviewDown,
        KeyCode::Char('e') => Action::External,
        KeyCode::Char('E') => Action::Devices,
        KeyCode::Char('N') => Action::Network,
        KeyCode::Char('G') => Action::OpenTrash,
        KeyCode::Char('b') => Action::Bookmarks,
        KeyCode::Char('B') => Action::AddBookmark,
        KeyCode::Char('o') => Action::NewTab,
        KeyCode::Char('w') => Action::CloseTab,
        KeyCode::Tab => Action::NextTab,
        KeyCode::BackTab => Action::PrevTab,
        KeyCode::Char('_') => Action::ToggleSplit,
        KeyCode::Char('%') => Action::SwitchPane,
        KeyCode::Char(c @ '1'..='9') => Action::GoTab(c as usize - '1' as usize),
        KeyCode::Char('q') | KeyCode::Char('Q') => Action::Quit,
        _ => return None,
    };
    Some(a)
}
