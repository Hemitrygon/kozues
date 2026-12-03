//! アプリの状態と、キーごとの動き。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::icons::IconSet;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keymap::{self, Action};
use crate::config::{self, Config};
use crate::dirsize::{SizeEvent, SizeWorker};
use crate::sysinfo::{self, Usage};
use crate::fileops::{self, Op, Undo};
use crate::watch::DirWatcher;
use crate::preview::{Preview, PreviewWorker};
use crate::search::{DeepSearch, NameMatcher};
use crate::loader::{Counter, Loader, NO_PERMISSION};
use crate::prompt::{Context, PromptWorker};
use crate::shell;
use crate::sort::{SortKey, SortSpec};
use crate::tree::{Children, Kind, NodeId, Row, RowKind, Tree};

/// 一覧の窓（ゴミ箱・ブックマーク）。
pub struct ListView {
    pub kind: ListKind,
    pub rows: Vec<ListRow>,
    pub selected: usize,
    pub offset: usize,
    /// 選んだ行（ゴミ箱で、まとめて戻す・削除するとき）。
    pub picked: HashSet<usize>,
}

pub enum ListKind {
    Trash(Vec<trash::TrashItem>),
    Bookmarks,
    /// 詳しい情報（行は「項目名・値」）。
    Info,
    /// デバイス（行ごとに、開く場所かマウントする物と、その /dev の名前・取り外せる物か）。
    Devices(Vec<DevTarget>, Vec<(String, bool)>),
    /// ファイルを開くアプリ（候補, 開くファイル）。
    Open(Vec<crate::opener::Choice>, PathBuf),
    /// ネットワーク（行ごとの接続先）。
    Network(Vec<crate::network::Place>),
}

/// デバイスの窓で、KDE Connect の機器の行に付ける印（/dev の名前の代わり）。
const PHONE_PREFIX: &str = "kdeconnect:";

/// デバイスの窓の 1 行で Enter を押したときの行き先。
#[derive(Clone)]
pub enum DevTarget {
    Open(PathBuf),
    /// まだマウントしていない（/dev の名前, 表示の名前）。
    Mount(String, String),
    /// KDE Connect の機器（ID）。開くときにマウントする。
    Phone(String),
}

pub struct ListRow {
    pub title: String,
    pub detail: String,
}

/// タブ（固定しているフォルダと、カーソルの場所だけを覚える）。
#[derive(Clone)]
pub struct TabSnap {
    root: PathBuf,
    cursor: Option<PathBuf>,
}

/// ホームを「~」にした表示用のパス。
fn pretty(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some(rest) if home.len() > 1 && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// ゴミ箱の窓で対象にする物：選んだ行があればそれ、なければカーソルの行。
fn picked_items(items: &[trash::TrashItem], picked: &HashSet<usize>, cursor: usize) -> Vec<trash::TrashItem> {
    if picked.is_empty() {
        return vec![items[cursor].clone()];
    }
    let mut idx: Vec<usize> = picked.iter().copied().filter(|&i| i < items.len()).collect();
    idx.sort_unstable();
    idx.into_iter().map(|i| items[i].clone()).collect()
}

/// 分割ビューの、控えの区画（操作していない方）。`%` で操作中の区画と入れ替える。
#[derive(Default)]
pub struct PaneState {
    tree: Option<Tree>,
    rows: Vec<Row>,
    cursor: usize,
    offset: usize,
    view_height: usize,
    filter: Option<Filter>,
    pending_reveal: Option<PathBuf>,
    pending_select: Option<PathBuf>,
    pending_enter: Option<(NodeId, u64)>,
    last_cursor_y: usize,
    last_anchor: Option<NodeId>,
    shift: f32,
    shift_target: f32,
    keep_y: Option<usize>,
}

/// 実行する前の確認。
pub struct Confirm {
    pub title: &'static str,
    pub detail: String,
    pub action: ConfirmAction,
    /// ゴミ箱のように、気をつける操作か（色を変える）。
    pub danger: bool,
    /// 注意書き（あれば、本文のあとに目立つ色で出す）。
    pub note: Option<&'static str>,
}

pub enum ConfirmAction {
    Submit(Op),
    /// はいと答えたら、続けてもう一度確かめる（完全に削除のとき）。
    Then(Box<Confirm>),
    /// 取り消しの積み上げの、いちばん上を元に戻す。
    Undo,
    /// root 権限（sudo）で開く。
    Admin(PathBuf),
    /// マウントして開く（/dev の名前）。
    Mount(String),
    /// 安全に取り外す（/dev の名前）。
    Eject(String),
}

/// 名前を短く並べる（3 つまで。「a.txt、b.txt ほか 2 件」）。
fn names_brief(paths: &[PathBuf]) -> String {
    let names: Vec<String> = paths
        .iter()
        .take(3)
        .map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        .collect();
    let mut s = names.join("、");
    if paths.len() > 3 {
        s.push_str(&format!(" ほか {} 件", paths.len() - 3));
    }
    s
}

/// コピー・切り取りした物。
#[derive(Clone)]
pub struct Clip {
    pub cut: bool,
    pub paths: Vec<PathBuf>,
}

/// 名前の入力欄。
pub struct Prompt {
    pub kind: PromptKind,
    pub input: LineInput,
}

pub enum PromptKind {
    Rename { from: PathBuf },
    NewFile { at: PathBuf },
    NewDir { at: PathBuf },
    /// ネットワークの接続先の URL。
    Connect,
    /// 圧縮して作るファイルの名前（`srcs` を、フォルダ `at` の中に）。
    Compress { srcs: Vec<PathBuf>, at: PathBuf },
}

impl PromptKind {
    pub fn label(&self) -> &'static str {
        match self {
            PromptKind::Rename { .. } => "名前の変更",
            PromptKind::NewFile { .. } => "新しいファイル",
            PromptKind::NewDir { .. } => "新しいフォルダ",
            PromptKind::Connect => "接続先の URL",
            PromptKind::Compress { .. } => "圧縮（.zip・.tar.gz など）",
        }
    }
}

/// 1 行の入力（カーソルつき）。`cursor` は文字の番号。
#[derive(Default)]
pub struct LineInput {
    pub text: String,
    pub cursor: usize,
}

impl LineInput {
    fn byte_at(&self, ci: usize) -> usize {
        self.text.char_indices().nth(ci).map(|(b, _)| b).unwrap_or(self.text.len())
    }

    /// キーで編集する。変わったら true。
    pub fn edit(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let len = self.text.chars().count();
        match key.code {
            KeyCode::Char('u') if ctrl => {
                self.text.clear();
                self.cursor = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                let b = self.byte_at(self.cursor);
                self.text.insert(b, c);
                self.cursor += 1;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                let b = self.byte_at(self.cursor - 1);
                self.text.remove(b);
                self.cursor -= 1;
            }
            KeyCode::Delete if self.cursor < len => {
                let b = self.byte_at(self.cursor);
                self.text.remove(b);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            _ => return false,
        }
        true
    }
}

/// フォルダの中の絞り込み。
pub struct Filter {
    /// 絞り込んでいるフォルダ。
    pub parent: NodeId,
    /// 絞り込んでいるフォルダの世代（そのフォルダが捨てられたら、絞り込みをやめる）。
    parent_gen: u64,
    pub query: String,
    /// 絞り込みを始めたときに選んでいた行（やめたら戻る）。
    origin: Option<NodeId>,
    /// 一致した子。
    pub keep: HashSet<NodeId>,
    /// 一致した文字の位置（名前の文字の番号）。
    pub indices: HashMap<NodeId, Vec<usize>>,
}

/// カーソルの下に、いくつ先まで先読みするか。
const PREFETCH_AHEAD: usize = 4;
const MESSAGE_TTL: Duration = Duration::from_secs(4);
/// カーソルの名前が、名前を置ける幅のこの割合より右へ行くと、ツリーを左へずらし始める。
const ANCHOR: f32 = 0.6;
/// 1 階層ぶんの字下げ（文字数）。
/// 枝の「─」は INDENT - 3 本（├ と、開閉の印「▸ 」の分を除く）。
pub const INDENT: usize = 13;
/// カーソルよりこの数だけ上の階層から上は、祖先（親たち）だけを見せ、ほかは隠す。
pub const KEEP_LEVELS: usize = 2;
/// 横すべりの速さ（小さいほど速い。秒）。
const SLIDE_TAU: f32 = 0.06;

/// フォルダの中での動き方。
#[derive(Clone, Copy)]
enum Step {
    By(isize),
    First,
    Last,
}

/// 選んだ行へ至る枝の情報。
pub struct Focus {
    /// カーソルへ至る祖先の行（深さの順）。
    pub ancestors: Vec<usize>,
    /// 画面に出す行（上の階層の、祖先でない行を除いたもの）。小さい順。
    pub visible: Vec<usize>,
    /// 隠し始める境目の祖先（この祖先の中身は全部見せる）。
    pub anchor_row: usize,
}

pub struct App {
    pub tree: Tree,
    loader: Loader,
    pub sort: SortSpec,
    pub show_hidden: bool,
    pub icons: IconSet,
    pub rows: Vec<Row>,
    pub cursor: usize,
    /// 画面のいちばん上に出している行。
    pub offset: usize,
    /// ツリーの欄の高さ（描くたびに画面側が入れる）。
    pub view_height: usize,
    /// 下のキー一覧を出すか。
    pub show_keys: bool,
    message: Option<(String, Instant)>,
    pub quit: bool,
    /// 画面全体を描き直す頼み（メインのループが受け取る）。
    pub full_redraw: bool,
    pub filter: Option<Filter>,
    pub search: Option<DeepSearch>,
    /// この時刻を過ぎたら、使い終わったメモリを OS に返す（検索のあと）。
    trim_at: Option<Instant>,
    /// あと何回返すか（裏のスレッドが止まるまで少しかかるので、間をおいて数回）。
    trims_left: u8,
    /// 検索で、隠し・除外も探すか（次に開いたときも覚えておく）。
    search_all: bool,
    /// ツリーを開いてたどり着きたい場所（検索の結果）。
    pending_reveal: Option<PathBuf>,
    pub preview_on: bool,
    previewer: PreviewWorker,
    preview: Option<(PathBuf, Preview)>,
    /// 画像を端末に描く道具（起動時に端末へ問い合わせて決める）。
    pub picker: Option<ratatui_image::picker::Picker>,
    /// ファイルの中身で探す窓（g）。
    pub grep: Option<crate::grep::ContentSearch>,
    /// 中身で検索して移ったときの（ファイル, 行）。プレビューをその行まで送る。
    grep_line: Option<(PathBuf, usize)>,
    /// 前に描いたときの（見つかった数, 探している途中か）。変わったら描き直す。
    grep_seen: (usize, bool, u64),
    /// 今の画像のプレビュー（描くたびに大きさを合わせる）。
    pub image_state: std::cell::RefCell<Option<(PathBuf, ratatui_image::protocol::StatefulProtocol)>>,
    /// 前の画面で画像を描いた場所（変わったら画面全体を描き直して、前の画像を消す）。
    pub image_drawn: std::cell::RefCell<Option<(PathBuf, ratatui::layout::Rect)>>,
    asked_preview: Option<PathBuf>,
    /// 印を付けた物。
    /// 印を付けた物（値はフォルダかどうか）。
    pub marked: HashMap<PathBuf, bool>,
    /// コピー・切り取りした物。
    pub clipboard: Option<Clip>,
    /// 名前の入力欄（名前の変更・新規作成）。
    pub name_input: Option<Prompt>,
    /// ゴミ箱へ送る前の確認。
    pub confirm: Option<Confirm>,
    ops: fileops::Worker,
    /// 動いている操作の数と、進み具合（名前, 済んだバイト, 全体）。
    running: usize,
    pub progress: Option<(String, u64, u64)>,
    undo_stack: Vec<Undo>,
    /// 読み込みが届いたら、カーソルを合わせたい場所（作った物など）。
    pending_select: Option<PathBuf>,
    watcher: DirWatcher,
    /// 見張るフォルダを合わせ直すか（行が変わったとき）。
    watch_dirty: bool,
    pub list: Option<ListView>,
    bookmarks: Vec<PathBuf>,
    tabs: Vec<TabSnap>,
    pub active_tab: usize,
    follow_shell: bool,
    /// シェルを開く頼み（メインのループが受け取って実行する）。
    pub pending_shell: Option<(PathBuf, NodeId)>,
    pub home: PathBuf,
    prompt: PromptWorker,
    contexts: HashMap<PathBuf, Context>,
    asked_context: Option<PathBuf>,
    /// 前の画面でのカーソルの縦位置と、境目の祖先（隠す行が変わっても視点を保つため）。
    last_cursor_y: usize,
    last_anchor: Option<NodeId>,
    /// 横すべりの今の位置と、目指す位置（文字数）。
    pub shift: f32,
    shift_target: f32,
    last_frame: Instant,
    /// 開いて中へ入ろうとしたが、まだ読み込み中のディレクトリ。届いたら中へ入る。
    pending_enter: Option<(NodeId, u64)>,
    /// 次に描くとき、カーソルをこの縦位置に合わせる（ソートのとき）。
    keep_y: Option<usize>,
    /// 分割ビューの控えの区画（分割していなければ None）。
    pub other: Option<PaneState>,
    /// 操作中の区画が上か。
    pub active_top: bool,
    /// 控えの区画を描いているとき true（カーソルの行を目立たせない）。
    pub drawing_inactive: bool,
    /// 下の階層の合計を計算する係と、今の頼みの番号。
    sizer: SizeWorker,
    size_job: u64,
    /// 計算中のフォルダの名前（計算していなければ None）。
    pub sizing: Option<String>,
    /// 計算した合計（フォルダのパス → 合計）。読み直したノードにも入れる。
    deep_sizes: crate::tree::DeepSizes,
    /// 計算の途中で並べ直す・描き直すための時刻。
    size_sorted_at: Instant,
    size_drawn_at: Instant,
    size_resort_due: bool,
    /// 計算の途中の並べ直しで、カーソルを同じ番目に残すか（z のあとカーソルを動かしたら、物に付いていく）。
    size_keep_place: bool,
    /// 前に並べ直したときのカーソルの行（動かしたかを見る）。
    size_anchor: usize,
    /// まだ読み込んでいないフォルダの項目の数を数える係と、頼んだフォルダ。
    counter: Counter,
    counts_dirty: bool,
    /// 前に数える物を選んだときの（表示の始まり, 行の数, 区画）。変わったら選び直す。
    counts_key: (usize, usize, bool),
    /// このソフトのメモリ・CPU の使用量。
    pub usage: Usage,
    pub show_usage: bool,
    /// 全ての物理ストレージの使用量（キーの一覧を出しているときだけ測る）。
    pub disks: Vec<crate::storage::Disk>,
    /// 裏で測っているストレージの使用量の受け口と、次に測る時刻。
    disks_rx: Option<crossbeam_channel::Receiver<Vec<crate::storage::Disk>>>,
    disks_due: Instant,
    /// root 権限で動いているか。
    pub admin: bool,
    /// root 権限で開く頼み（メインのループが受け取って実行する）。
    pub pending_admin: Option<PathBuf>,
    /// プレビューのスクロール（上から何行目から出すか）と、プレビューの欄の高さ（画面側が入れる）。
    pub preview_scroll: usize,
    pub preview_height: usize,
    /// 前に選んだアプリの名前（次に開くとき、そこにカーソルを合わせる）。
    last_app: Option<String>,
    /// 端末のエディタで開く頼み（コマンド, ファイル）。メインのループが受け取って実行する。
    pub pending_terminal: Option<(Vec<String>, PathBuf)>,
    /// スクロールしている物（選んだ物が変わったら、スクロールを戻す）。
    preview_owner: Option<PathBuf>,
    /// マウントの結果を待っているか。
    mount_rx: Option<crossbeam_channel::Receiver<Result<PathBuf, String>>>,
    /// 取り外しの結果（知らせる文か、エラー）。
    eject_rx: Option<crossbeam_channel::Receiver<Result<String, String>>>,
    /// ネットワーク：見つかったサーバー（裏で探す）と、接続の結果。
    found_rx: Option<crossbeam_channel::Receiver<Vec<crate::network::Place>>>,
    connect_rx: Option<crossbeam_channel::Receiver<Result<PathBuf, String>>>,
}

impl App {
    pub fn new(root: PathBuf, icons: IconSet, cfg: &Config) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let mut app = App {
            tree: Tree::new(&root),
            loader: Loader::new(4),
            sort: cfg.sort_spec(),
            show_hidden: cfg.show_hidden,
            icons,
            rows: Vec::new(),
            cursor: 0,
            offset: 0,
            view_height: 20,
            show_keys: cfg.show_keys,
            message: None,
            quit: false,
            full_redraw: false,
            filter: None,
            search: None,
            trim_at: None,
            trims_left: 0,
            search_all: false,
            pending_reveal: None,
            preview_on: cfg.preview,
            previewer: PreviewWorker::new(),
            picker: None,
            grep: None,
            grep_line: None,
            grep_seen: (0, false, 0),
            image_state: std::cell::RefCell::new(None),
            image_drawn: std::cell::RefCell::new(None),
            preview: None,
            asked_preview: None,
            marked: HashMap::new(),
            clipboard: None,
            name_input: None,
            confirm: None,
            ops: fileops::Worker::new(),
            running: 0,
            progress: None,
            undo_stack: Vec::new(),
            pending_select: None,
            watcher: DirWatcher::new(),
            watch_dirty: true,
            list: None,
            bookmarks: config::load_bookmarks(),
            tabs: vec![TabSnap { root: root.clone(), cursor: None }],
            active_tab: 0,
            follow_shell: cfg.follow_shell,
            pending_shell: None,
            home,
            prompt: PromptWorker::new(),
            contexts: HashMap::new(),
            asked_context: None,
            shift: 0.0,
            shift_target: 0.0,
            last_frame: Instant::now(),
            pending_enter: None,
            keep_y: None,
            other: None,
            active_top: true,
            drawing_inactive: false,
            last_cursor_y: 0,
            last_anchor: None,
            sizer: SizeWorker::new(),
            size_job: 0,
            sizing: None,
            deep_sizes: Default::default(),
            size_sorted_at: Instant::now(),
            size_drawn_at: Instant::now(),
            size_resort_due: false,
            size_keep_place: true,
            size_anchor: 0,
            counter: Counter::new(2),
            counts_dirty: true,
            counts_key: (usize::MAX, 0, true),
            usage: Usage::new(),
            disks: Vec::new(),
            disks_rx: None,
            disks_due: Instant::now(),
            show_usage: cfg.show_usage,
            admin: sysinfo::is_root(),
            pending_admin: None,
            preview_scroll: 0,
            preview_height: 20,
            preview_owner: None,
            last_app: None,
            pending_terminal: None,
            mount_rx: None,
            eject_rx: None,
            found_rx: None,
            connect_rx: None,
        };
        let root = app.tree.root;
        app.request_load(root);
        app.refresh(Some(root));
        app
    }

    // ── 読み込み ────────────────────────────────

    /// まだ読んでいないディレクトリなら、読み込みを頼む。
    fn request_load(&mut self, id: NodeId) {
        let node = self.tree.get(id);
        if !node.is_dir_like() || !matches!(node.children, Children::NotLoaded) {
            return;
        }
        let (generation, path) = (node.generation, node.path.clone());
        self.tree.get_mut(id).children = Children::Loading;
        let seq = self.tree.begin_listing(id);
        self.loader.request(id, generation, seq, path);
    }

    /// 読み込み済みでも読み直す（中身は届くまで今のまま見せる）。
    fn request_reload(&mut self, id: NodeId) {
        let node = self.tree.get(id);
        if !node.is_dir_like() {
            return;
        }
        let (generation, path) = (node.generation, node.path.clone());
        if !matches!(node.children, Children::Loaded(_)) {
            self.tree.get_mut(id).children = Children::Loading;
        }
        let seq = self.tree.begin_listing(id);
        self.loader.request(id, generation, seq, path);
    }

    /// 届いた読み込み結果を取り込む。何か変わったら true。
    pub fn drain_loader(&mut self) -> bool {
        let mut changed = false;
        let mut other_changed = false;
        while let Ok(l) = self.loader.rx.try_recv() {
            if self.tree.owns(l.id, l.generation) {
                changed |= self.tree.apply_listing(l.id, l.generation, l.seq, l.result, &self.sort, &self.deep_sizes);
            } else if let Some(t) = self.other.as_mut().and_then(|o| o.tree.as_mut()) {
                // 控えの区画のツリーあての結果。
                other_changed |= t.apply_listing(l.id, l.generation, l.seq, l.result, &self.sort, &self.deep_sizes);
            }
        }
        if other_changed {
            self.swap_pane();
            let sel = self.selected();
            self.refresh(sel);
            if self.pending_reveal.is_some() {
                self.try_reveal();
            }
            self.swap_pane();
        }
        if changed {
            let sel = self.selected();
            self.refresh(sel);
            if let Some((id, generation)) = self.pending_enter {
                // 番号だけでなく世代も確かめる（中身を放したあと、同じ番号が別の物に使われることがある）。
                if sel == Some(id) && self.tree.owns(id, generation) {
                    if matches!(self.tree.get(id).children, Children::Loaded(_) | Children::Error(_)) {
                        self.pending_enter = None;
                        self.step_inside();
                        self.offer_admin(id);
                    }
                } else {
                    self.pending_enter = None;
                }
            }
            if self.pending_reveal.is_some() {
                self.try_reveal();
            }
            if self.filter.is_some() {
                self.update_filter(false);
            }
            if let Some(p) = self.pending_select.clone()
                && let Some(i) = self.rows.iter().position(|r| {
                    matches!(r.kind, RowKind::Node(id) if self.tree.get(id).path == p)
                }) {
                    self.cursor = i;
                    self.pending_select = None;
                }
            self.prefetch();
        }
        // 控えの区画だけが変わったときも描き直す。
        changed || other_changed
    }

    /// 開いている全てのフォルダを、両方の区画で読み直す（ファイル操作・エディタ・root 権限から戻ったとき）。
    fn reload_all(&mut self) {
        for pane in 0..2 {
            if pane == 1 {
                if self.other.is_none() {
                    break;
                }
                self.swap_pane();
            }
            let root = self.tree.root;
            for id in self.tree.expanded_under(root) {
                self.request_reload(id);
            }
            if pane == 1 {
                self.swap_pane();
            }
        }
        self.contexts.clear();
        self.asked_context = None;
        self.asked_preview = None;
    }

    /// ツリーを別の場所で作り直す。古いノードの番号を指す待ちの状態も捨てる。
    fn reset_tree(&mut self, path: &Path) {
        self.filter = None;
        self.pending_enter = None;
        self.pending_reveal = None;
        self.pending_select = None;
        self.last_anchor = None;
        self.tree.reset(path);
    }

    /// カーソルの近くのディレクトリを先に読んでおく。
    fn prefetch(&mut self) {
        let ids: Vec<NodeId> = self
            .rows
            .iter()
            .skip(self.cursor)
            .take(PREFETCH_AHEAD + 1)
            .filter_map(|r| match r.kind {
                RowKind::Node(id) => Some(id),
                _ => None,
            })
            .collect();
        for id in ids {
            self.request_load(id);
        }
    }

    // ── 行とカーソル ──────────────────────────────

    pub fn selected(&self) -> Option<NodeId> {
        self.rows.get(self.cursor).map(|r| r.kind.node())
    }

    fn selected_row(&self) -> Option<&Row> {
        self.rows.get(self.cursor)
    }

    /// 行を作り直し、`keep` のノードにカーソルを合わせる（見えなければ近くの祖先へ）。
    /// そのあと、カーソルから遠い、開いていないフォルダの中身を放す。
    pub fn refresh(&mut self, keep: Option<NodeId>) {
        self.refresh_rows(keep);
        self.unload_far();
    }

    /// カーソルから遠い、開いていないフォルダの中身を放す（先読み・たたんだ分が溜まり続けないように）。
    /// 行がツリーと合っている時（作り直した直後）にだけ呼ぶ。行が古いままだと、画面に出ている物を放してしまう。
    /// カーソルの上下 2 画面分と、先読みする所のフォルダは残す（少し動くたびに読み直さないように）。
    fn unload_far(&mut self) {
        let h = self.view_height.max(1);
        let from = self.cursor.saturating_sub(2 * h);
        let to = (self.cursor + 2 * h + PREFETCH_AHEAD + 1).min(self.rows.len());
        let keep: HashSet<NodeId> = self.rows[from.min(to)..to]
            .iter()
            .filter_map(|r| match r.kind {
                RowKind::Node(id) if self.tree.get(id).is_dir_like() => Some(id),
                _ => None,
            })
            .collect();
        if self.tree.unload_closed(&keep) >= 1000 {
            self.schedule_trim(1);
        }
    }

    fn refresh_rows(&mut self, keep: Option<NodeId>) {
        let old_cursor = self.cursor;
        // 今の行が消えたときのために、親と「フォルダの中で何番目か」を覚えておく。
        let place = match self.rows.get(self.cursor).map(|r| &r.kind) {
            Some(RowKind::Node(id)) if keep == Some(*id) && *id != self.tree.root => {
                let pos = self.siblings().iter().position(|&r| r == self.cursor).unwrap_or(0);
                self.tree.get(*id).parent.map(|p| (p, self.rows[self.cursor].depth, pos))
            }
            _ => None,
        };
        self.watch_dirty = true;
        self.counts_dirty = true;
        self.rows = self
            .tree
            .flatten(self.show_hidden, self.filter.as_ref().map(|f| (f.parent, &f.keep)));
        if let Some(i) = keep.and_then(|id| self.row_of(id)) {
            self.cursor = i;
            return;
        }
        // 消えていたら、同じフォルダの同じ位置（なければ最後）へ。フォルダが空なら親へ。
        if let Some((parent, depth, pos)) = place
            && let Some(pr) = self.row_of(parent) {
                let kids: Vec<usize> = (pr + 1..self.rows.len())
                    .take_while(|&i| self.rows[i].depth >= depth)
                    .filter(|&i| self.rows[i].depth == depth && matches!(self.rows[i].kind, RowKind::Node(_)))
                    .collect();
                self.cursor = kids.get(pos).or(kids.last()).copied().unwrap_or(pr);
                return;
            }
        let mut target = keep;
        while let Some(id) = target {
            if let Some(i) = self.row_of(id) {
                self.cursor = i;
                return;
            }
            if id == self.tree.root {
                break;
            }
            target = self.tree.get(id).parent;
        }
        self.cursor = old_cursor.min(self.rows.len().saturating_sub(1));
    }

    fn move_to(&mut self, i: usize) {
        let before = self.enclosing_dirs();
        self.cursor = i.min(self.rows.len().saturating_sub(1));
        // 中に居たディレクトリから出たら、そのディレクトリを畳む。
        let after = self.enclosing_dirs();
        let left: Vec<NodeId> = before
            .into_iter()
            .filter(|d| !after.contains(d) && *d != self.tree.root)
            .collect();
        if !left.is_empty() {
            for d in left {
                self.tree.get_mut(d).expanded = false;
            }
            let sel = self.selected();
            self.refresh(sel);
        }
        self.prefetch();
    }

    /// カーソルが「中に居る」ディレクトリ（カーソルの行を含む祖先。カーソル自身は含まない）。
    fn enclosing_dirs(&self) -> Vec<NodeId> {
        let Some(row) = self.rows.get(self.cursor) else { return Vec::new() };
        let mut out = Vec::new();
        let mut cur = match &row.kind {
            RowKind::Node(id) => self.tree.get(*id).parent,
            // 「読み込み中」などの行は、そのディレクトリの中に居る。
            other => Some(other.node()),
        };
        while let Some(id) = cur {
            out.push(id);
            if id == self.tree.root {
                break;
            }
            cur = self.tree.get(id).parent;
        }
        out
    }

    fn row_of(&self, id: NodeId) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| matches!(r.kind, RowKind::Node(n) if n == id))
    }

    // ── メッセージ ───────────────────────────────

    pub fn flash(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), Instant::now()));
    }

    pub fn message(&self) -> Option<&str> {
        match &self.message {
            Some((m, t)) if t.elapsed() < MESSAGE_TTL => Some(m),
            _ => None,
        }
    }

    pub fn message_expired(&self) -> bool {
        matches!(&self.message, Some((_, t)) if t.elapsed() >= MESSAGE_TTL)
    }

    pub fn clear_message(&mut self) {
        self.message = None;
    }

    // ── 動き ────────────────────────────────────

    pub fn handle(&mut self, action: Action) {
        // root 権限のときは読み取りのみ（ファイルを変える操作と、シェルは使えない）。
        if self.admin && edits(action) {
            return self.flash("root 権限では読み取りのみ");
        }
        match action {
            // 上下の移動は、今いるフォルダの中だけ（端まで行くと反対の端へ回る）。
            Action::Up => self.move_in_folder(Step::By(-1), true),
            Action::Down => self.move_in_folder(Step::By(1), true),
            Action::PageUp => self.move_in_folder(Step::By(-((self.view_height / 2).max(1) as isize)), false),
            Action::PageDown => self.move_in_folder(Step::By((self.view_height / 2).max(1) as isize), false),
            Action::Top => self.move_in_folder(Step::First, false),
            Action::Bottom => self.move_in_folder(Step::Last, false),
            Action::Back => self.go_back(),
            Action::Toggle => self.toggle(),
            Action::Open => self.open(),
            Action::RootHere => self.root_here(),
            Action::RootUp => self.root_up(),
            Action::RootHome => {
                let home = self.home.clone();
                self.reset_tree(&home);
                let root = self.tree.root;
                self.request_load(root);
                self.refresh(Some(root));
                self.flash(format!("固定: {}", home.display()));
            }
            Action::CollapseAll => {
                self.tree.collapse_all();
                let root = self.tree.root;
                self.refresh(Some(root));
            }
            Action::ToggleHidden => {
                self.show_hidden = !self.show_hidden;
                let sel = self.selected();
                self.refresh(sel);
                // 控えの区画も同じ設定で作り直す。
                if self.other.is_some() {
                    self.swap_pane();
                    let sel = self.selected();
                    self.refresh(sel);
                    self.swap_pane();
                }
                self.flash(if self.show_hidden {
                    "隠しファイル: 表示"
                } else {
                    "隠しファイル: 非表示"
                });
            }
            Action::NextSortKey => {
                // z・Z のあとは、普通の並べ方に戻る（再帰の合計は使わない）。
                if self.sort.deep {
                    self.sort.deep = false;
                } else {
                    self.sort.key = self.sort.key.next();
                }
                self.apply_sort();
                self.flash(format!("ソート: {}", self.sort.describe()));
            }
            Action::ReverseSort => {
                self.sort.deep = false;
                self.sort.reverse = !self.sort.reverse;
                self.apply_sort();
                self.flash(format!("ソート: {}", self.sort.describe()));
            }
            Action::ToggleDirsFirst => {
                self.sort.dirs_first = !self.sort.dirs_first;
                self.apply_sort();
                self.flash(if self.sort.dirs_first {
                    "フォルダを先に: オン"
                } else {
                    "フォルダを先に: オフ"
                });
            }
            Action::Shell => self.shell_here(),
            Action::Reload => {
                self.reload_all();
                self.tree.forget_counts();
                if let Some(t) = self.other.as_mut().and_then(|o| o.tree.as_mut()) {
                    t.forget_counts();
                }
                self.counts_dirty = true;
                self.asked_preview = None;
                self.asked_context = None;
                self.full_redraw = true;
                self.flash("再読み込み");
            }
            Action::ToggleKeys => {
                self.show_keys = !self.show_keys;
                // 開いたらすぐ測り直す。
                self.disks_due = Instant::now();
            }
            Action::Filter => self.start_filter(),
            Action::Search => self.start_search(),
            Action::Mark => self.toggle_mark(),
            Action::Unmark => {
                self.marked.clear();
                self.flash("選択をすべて解除しました");
            }
            Action::Uncut => {
                if self.clipboard.as_ref().is_some_and(|c| c.cut) {
                    self.clipboard = None;
                    self.flash("切り取りをすべて解除しました");
                } else {
                    self.flash("切り取りはありません");
                }
            }
            Action::Copy => self.set_clipboard(false),
            Action::Cut => self.set_clipboard(true),
            Action::Paste => self.paste(),
            Action::PasteLink => self.paste_link(),
            Action::CopyPath => self.copy_path(),
            Action::Compress => self.start_compress(),
            Action::Extract => self.extract_here(),
            Action::Grep => self.start_grep(),
            Action::Rename => self.start_rename(),
            Action::NewFile => self.start_new(false),
            Action::NewDir => self.start_new(true),
            Action::Trash => self.ask_trash(),
            Action::Undo => self.undo(),
            Action::OpenTrash => self.open_trash(),
            Action::Bookmarks => self.open_bookmarks(),
            Action::AddBookmark => self.add_bookmark(),
            Action::NewTab => self.new_tab(),
            Action::CloseTab => self.close_tab(),
            Action::NextTab => self.switch_tab(true),
            Action::PrevTab => self.switch_tab(false),
            Action::GoTab(n) => self.go_tab(n),
            Action::ToggleSplit => self.toggle_split(),
            Action::SwitchPane => self.switch_pane(),
            Action::DeepSize(reverse) => self.deep_size(reverse),
            Action::Info => self.open_info(),
            Action::Admin => self.admin_here(),
            Action::PreviewUp => self.scroll_preview(false),
            Action::PreviewDown => self.scroll_preview(true),
            Action::External => self.open_external(),
            Action::Devices => self.open_devices(false),
            // root 権限では、利用者のセッションの kio-fuse を使えないので開かない。
            Action::Network if self.admin => self.flash("root 権限では使えません"),
            Action::Network => self.open_network(),
            Action::TogglePreview => {
                self.preview_on = !self.preview_on;
                self.asked_preview = None;
            }
            Action::Quit => self.quit = true,
        }
    }

    /// 並べ直す。カーソルの位置（フォルダの中で何番目か）は動かさず、その下の物が入れ替わる。
    fn apply_sort(&mut self) {
        self.resort(true);
    }

    /// 並べ直す。`keep_place` なら、カーソルはフォルダの中の同じ番目に残る（その下の物が入れ替わる）。
    /// そうでなければ、カーソルは同じ物に付いていく（計算の途中で並べ直すとき）。
    /// どちらも、カーソルの画面の上での行は保つ。
    fn resort(&mut self, keep_place: bool) {
        let pos = self.siblings().iter().position(|&r| r == self.cursor).filter(|_| keep_place);
        // 画面の上での行も保つ（上の階層の並びが変わっても、カーソルの行は動かさない）。
        let f = self.focus();
        let vc = f.visible.binary_search(&self.cursor).unwrap_or(0);
        self.keep_y = Some(vc.saturating_sub(self.offset));
        self.tree.resort(&self.sort);
        let sel = self.selected();
        self.refresh(sel);
        // 控えの区画も並べ直す（カーソルは同じ物に付いていく）。
        if self.other.is_some() {
            self.swap_pane();
            self.tree.resort(&self.sort);
            let sel = self.selected();
            self.refresh(sel);
            self.swap_pane();
        }
        if let Some(k) = pos {
            let sib = self.siblings();
            if let Some(&r) = sib.get(k) {
                self.cursor = r;
            }
        }
        self.prefetch();
    }

    /// 今いるフォルダの中の行（カーソルと同じ親を持つ行）。
    fn siblings(&self) -> Vec<usize> {
        let n = self.rows.len();
        let Some(row) = self.rows.get(self.cursor) else { return Vec::new() };
        let depth = row.depth;
        if depth == 0 {
            return vec![self.cursor];
        }
        // 親の行を上へ探し、その中で同じ深さの行を集める。
        let mut p = self.cursor;
        while p > 0 && self.rows[p].depth >= depth {
            p -= 1;
        }
        let mut out = Vec::new();
        let mut i = p + 1;
        while i < n && self.rows[i].depth >= depth {
            if self.rows[i].depth == depth && matches!(self.rows[i].kind, RowKind::Node(_)) {
                out.push(i);
            }
            i += 1;
        }
        if out.is_empty() {
            out.push(self.cursor);
        }
        out
    }

    fn move_in_folder(&mut self, step: Step, wrap: bool) {
        let sib = self.siblings();
        if sib.is_empty() {
            return;
        }
        // 動かす先がない（このフォルダに 1 つだけ）のに上下を押したら、中へ降りる。
        if sib.len() == 1 && sib[0] == self.cursor
            && let Step::By(d) = step {
                return self.descend(d < 0);
            }
        let len = sib.len() as isize;
        let here = sib.iter().position(|&r| r == self.cursor).unwrap_or(0) as isize;
        let target = match step {
            Step::First => 0,
            Step::Last => len - 1,
            Step::By(d) if wrap => (here + d).rem_euclid(len),
            Step::By(d) => (here + d).clamp(0, len - 1),
        };
        self.move_to(sib[target as usize]);
    }

    /// 戻る：親へ移り、親を畳む（子ディレクトリは畳まれる）。根では根を一つ上へ。
    fn go_back(&mut self) {
        self.pending_enter = None;
        let Some(row) = self.selected_row() else { return };
        let id = row.kind.node();
        let parent = match row.kind {
            RowKind::Node(_) => {
                if id == self.tree.root {
                    // 根から出る：根を一つ上へ広げ、出てきたフォルダ（元の根）を畳む。
                    self.root_up();
                    if self.tree.root != id {
                        self.tree.collapse_descendants(id);
                        self.tree.get_mut(id).expanded = false;
                        self.refresh(Some(id));
                    }
                    return;
                }
                self.tree.get(id).parent
            }
            // 「読み込み中」などの行は、そのディレクトリが親。
            _ => Some(id),
        };
        let Some(p) = parent else { return };
        // 親へ戻ったら、親の中のフォルダはすべて畳む（次に入ったとき開いたままにならないように）。
        self.tree.collapse_descendants(p);
        if p != self.tree.root {
            self.tree.get_mut(p).expanded = false;
        }
        self.refresh(Some(p));
        self.prefetch();
    }

    /// →・Enter：ディレクトリを開いて、最初の子へ入る。まだ読み込み中なら、届いてから入る。
    fn enter_dir(&mut self) {
        let Some(id) = self.selected() else { return };
        if !matches!(self.rows[self.cursor].kind, RowKind::Node(_)) {
            return;
        }
        if !self.tree.get(id).is_dir_like() {
            return;
        }
        if self.offer_admin(id) {
            return;
        }
        if !self.tree.get(id).expanded {
            self.tree.get_mut(id).expanded = true;
            self.request_load(id);
            self.refresh(Some(id));
            self.prefetch_children(id);
        }
        if matches!(self.tree.get(id).children, Children::Loaded(_)) {
            self.step_inside();
        } else {
            self.pending_enter = Some((id, self.tree.get(id).generation));
        }
    }

    /// フォルダに入る。`last` なら最後の子へ（上キーで降りたとき）。
    fn descend(&mut self, last: bool) {
        let Some(id) = self.selected() else { return };
        if !matches!(self.rows[self.cursor].kind, RowKind::Node(_)) || !self.tree.get(id).is_dir_like() {
            return;
        }
        self.enter_dir();
        if last && self.selected() != Some(id) {
            self.move_in_folder(Step::Last, false);
        }
    }

    /// カーソルのすぐ下が子なら、そこへ移る（空なら動かない）。
    fn step_inside(&mut self) {
        let here = self.rows[self.cursor].depth;
        if let Some(next) = self.rows.get(self.cursor + 1)
            && next.depth > here && matches!(next.kind, RowKind::Node(_)) {
                self.move_to(self.cursor + 1);
            }
    }

    /// 開いたディレクトリの、最初のいくつかの子を先に読んでおく。
    fn prefetch_children(&mut self, id: NodeId) {
        if let Children::Loaded(kids) = &self.tree.get(id).children {
            let kids: Vec<NodeId> = kids.iter().copied().take(PREFETCH_AHEAD).collect();
            for k in kids {
                self.request_load(k);
            }
        }
    }

    fn toggle(&mut self) {
        let Some(id) = self.selected() else { return };
        if !matches!(self.rows[self.cursor].kind, RowKind::Node(_)) {
            return;
        }
        let node = self.tree.get(id);
        if !node.is_dir_like() {
            return;
        }
        if node.expanded {
            if id == self.tree.root {
                return;
            }
            self.tree.get_mut(id).expanded = false;
        } else {
            self.tree.get_mut(id).expanded = true;
            self.request_load(id);
            self.prefetch_children(id);
        }
        self.refresh(Some(id));
    }

    fn open(&mut self) {
        let Some(id) = self.selected() else { return };
        // 「権限がありません」の行で Enter：root 権限で開くかを聞く。
        if matches!(self.rows[self.cursor].kind, RowKind::Error(_)) {
            self.offer_admin(id);
            return;
        }
        let node = self.tree.get(id);
        if node.is_dir_like() {
            return self.enter_dir();
        }
        // 開くアプリを選ぶ窓を出す（root 権限のときは、端末で読み取りのみの less だけ）。
        let path = node.path.clone();
        let choices = crate::opener::choices(&path, self.admin);
        if choices.is_empty() {
            return self.flash("root 権限では読み取りのみ");
        }
        let rows = choices.iter().map(|c| ListRow { title: c.name.clone(), detail: c.detail() }).collect();
        // 前に選んだアプリにカーソルを合わせる。
        let selected = self.last_app.as_ref().and_then(|n| choices.iter().position(|c| &c.name == n)).unwrap_or(0);
        self.list = Some(ListView { kind: ListKind::Open(choices, path), rows, selected, offset: 0, picked: HashSet::new() });
    }

    /// 選んだアプリでファイルを開く。端末のエディタは、メインのループが画面を閉じてから動かす。
    fn launch(&mut self, choice: crate::opener::Choice, path: PathBuf) {
        use crate::opener::How;
        self.last_app = Some(choice.name.clone());
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
        let res = match choice.how {
            How::Default => shell::open_default(&path),
            How::Gui(args) => crate::opener::spawn_gui(&args, &dir),
            How::Terminal(args) => {
                self.pending_terminal = Some((args, path));
                return;
            }
        };
        match res {
            Ok(()) => self.flash(format!("開く: {name}（{}）", choice.name)),
            Err(e) => self.flash(format!("開けません: {e}")),
        }
    }

    /// 端末のエディタから戻ったら、開いているところとプレビューを読み直す。
    pub fn after_editor(&mut self, res: std::io::Result<()>) {
        self.reload_all();
        match res {
            Ok(()) => self.flash("エディタから戻りました"),
            Err(e) => self.flash(format!("開けません: {e}")),
        }
    }

    /// 選んだディレクトリ（ファイルならその親）。
    pub fn selected_dir(&self) -> Option<NodeId> {
        let id = self.selected()?;
        if self.tree.get(id).is_dir_like() {
            Some(id)
        } else {
            self.tree.get(id).parent
        }
    }

    fn root_here(&mut self) {
        let Some(id) = self.selected_dir() else { return };
        self.tree.set_root(id);
        self.request_load(id);
        self.refresh(Some(id));
        self.offset = 0;
    }

    fn root_up(&mut self) {
        let sel = self.selected();
        let before = self.tree.root;
        if let Some(p) = self.tree.root_up() {
            self.request_reload(p);
        }
        if self.tree.root == before {
            self.flash("これより上はありません");
        }
        self.refresh(sel);
    }

    fn shell_here(&mut self) {
        let Some(id) = self.selected_dir() else { return };
        self.pending_shell = Some((self.tree.get(id).path.clone(), id));
    }

    /// シェルから戻ったら、その場所と、その下で開いているところを読み直す。
    pub fn after_shell(&mut self, id: NodeId, last: Option<PathBuf>) {
        let start = self.tree.get(id).path.clone();
        for n in self.tree.expanded_under(id) {
            self.request_reload(n);
        }
        self.contexts.clear();
        self.asked_preview = None;
        self.asked_context = None;
        // ターミナルで別の場所へ移っていたら、ツリーもそこへ移す。
        match last.filter(|p| self.follow_shell && *p != start && p.is_dir()) {
            Some(p) => {
                let shown = pretty(&p.to_string_lossy(), &self.home.to_string_lossy());
                self.go_to_path(p);
                self.flash(format!("ターミナルから移動: {shown}"));
            }
            None => self.flash("ターミナルから戻りました"),
        }
    }

    // ── 見え方 ───────────────────────────────

    /// 選んだ行へ至る枝を求める。
    pub fn focus(&self) -> Focus {
        let n = self.rows.len();
        if n == 0 {
            return Focus { ancestors: Vec::new(), visible: Vec::new(), anchor_row: 0 };
        }
        let cur = self.cursor.min(n - 1);
        let depth = self.rows[cur].depth;
        // 行は前順に並んでいるので、ある深さの直前の行がその深さの祖先になる。
        let mut ancestors = vec![0usize; depth];
        let mut want = depth;
        let mut i = cur;
        while want > 0 && i > 0 {
            i -= 1;
            if self.rows[i].depth == want - 1 {
                want -= 1;
                ancestors[want] = i;
            }
        }
        // 深さ t の祖先の中身と、それより上の祖先だけを見せる。
        let t = depth.saturating_sub(KEEP_LEVELS);
        let (visible, anchor_row) = if t == 0 {
            ((0..n).collect(), 0)
        } else {
            let a = ancestors[t];
            let mut end = a + 1;
            while end < n && self.rows[end].depth > t {
                end += 1;
            }
            let mut v: Vec<usize> = ancestors[..t].to_vec();
            v.extend(a..end);
            (v, a)
        };
        Focus { ancestors, visible, anchor_row }
    }

    /// ツリーの欄の幅から、横すべりの目指す位置を決める。カーソルの名前が
    /// 幅の ANCHOR の割合を越えたときだけ、1 階層ずつ左へずらす。
    pub fn set_slide_target(&mut self, width: usize) {
        let depth = self.rows.get(self.cursor).map(|r| r.depth).unwrap_or(0);
        let x = depth * INDENT;
        let anchor = (width as f32 * ANCHOR) as usize;
        let levels = x.saturating_sub(anchor + INDENT).div_ceil(INDENT);
        self.shift_target = (levels * INDENT) as f32;
    }

    /// 左へずらしている階層の数（目指す位置で数える）。
    pub fn shift_target_levels(&self) -> usize {
        self.shift_target as usize / INDENT
    }

    /// 横すべりを 1 こま進める。
    pub fn step_slide(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.033);
        self.last_frame = now;
        let k = 1.0 - (-dt / SLIDE_TAU).exp();
        self.shift += (self.shift_target - self.shift) * k;
        if (self.shift_target - self.shift).abs() < 0.3 {
            self.shift = self.shift_target;
        }
    }

    /// 横すべりを、動かさずに目指す位置へそろえる（控えの区画を描くとき）。
    pub fn snap_slide(&mut self) {
        self.shift = self.shift_target;
    }

    /// 動きの途中か（メインのループが、こまを送るかを決める）。
    pub fn animating(&self) -> bool {
        self.shift != self.shift_target
    }

    /// カーソルが画面に入るように、表示の始まり（見せる行の中での位置）を合わせる。
    /// 隠す行が変わったときは、カーソルの縦の位置を前と同じに保つ。
    pub fn scroll_into_view(&mut self, focus: &Focus, height: usize) {
        self.view_height = height;
        if height == 0 || focus.visible.is_empty() {
            return;
        }
        let vc = focus.visible.binary_search(&self.cursor).unwrap_or(0);
        let len = focus.visible.len();
        let anchor = Some(self.rows[focus.anchor_row].kind.node());
        if anchor != self.last_anchor {
            self.offset = vc.saturating_sub(self.last_cursor_y);
            self.last_anchor = anchor;
        }
        if let Some(y) = self.keep_y.take() {
            self.offset = vc.saturating_sub(y);
        }
        let margin = 3.min(height / 3);
        if vc < self.offset + margin {
            self.offset = vc.saturating_sub(margin);
        } else if vc + margin >= self.offset + height {
            self.offset = vc + margin + 1 - height;
        }
        self.offset = self.offset.min(len.saturating_sub(height));
        self.last_cursor_y = vc - self.offset;
    }

    // ── 場所の情報（starship 風）───────────────────

    /// 選んでいる場所の情報。まだなければ調べるよう頼み、届くまでは None。
    pub fn context(&self) -> Option<&Context> {
        let dir = self.selected_dir()?;
        self.contexts.get(&self.tree.get(dir).path)
    }

    /// 選んでいる場所の情報を、まだなら頼む。届いた結果を取り込む。何か届いたら true。
    pub fn update_context(&mut self) -> bool {
        let mut got = false;
        while let Ok((p, c)) = self.prompt.rx.try_recv() {
            // 訪れた場所の分だけ増え続けないよう、多くなったら捨てる。
            if self.contexts.len() >= 256 {
                self.contexts.clear();
            }
            self.contexts.insert(p, c);
            got = true;
        }
        // root 権限のときは、git などの外のコマンドを呼ばない（利用者のリポジトリの設定を、root で動かさないため）。
        if let Some(dir) = self.selected_dir().filter(|_| !self.admin) {
            let path = self.tree.get(dir).path.clone();
            if !self.contexts.contains_key(&path) && self.asked_context.as_ref() != Some(&path) {
                self.prompt.request(path.clone());
                self.asked_context = Some(path);
            }
        }
        got
    }

    // ── キー入力の振り分け ─────────────────────────

    /// キーを受け取る。検索や絞り込みの入力中は、文字をそちらへ回す。
    pub fn handle_key(&mut self, key: KeyEvent) {
        if self.confirm.is_some() {
            return self.confirm_key(key);
        }
        if self.name_input.is_some() {
            return self.prompt_key(key);
        }
        if self.list.is_some() {
            return self.list_key(key);
        }
        if self.search.is_some() {
            return self.search_key(key);
        }
        if self.grep.is_some() {
            return self.grep_key(key);
        }
        if self.filter.is_some() {
            return self.filter_key(key);
        }
        if let Some(a) = keymap::action_for(key) { self.handle(a) }
    }

    // ── フォルダの中の絞り込み ─────────────────────

    /// 今いるフォルダ（カーソルの親。根の行なら根）。
    fn current_folder(&self) -> Option<NodeId> {
        let row = self.rows.get(self.cursor)?;
        match row.kind {
            RowKind::Node(id) if id == self.tree.root => Some(id),
            RowKind::Node(id) => self.tree.get(id).parent,
            ref other => Some(other.node()),
        }
    }

    fn start_filter(&mut self) {
        let Some(parent) = self.current_folder() else { return };
        if !matches!(self.tree.get(parent).children, Children::Loaded(_)) {
            return;
        }
        self.filter = Some(Filter {
            parent,
            parent_gen: self.tree.get(parent).generation,
            query: String::new(),
            origin: self.selected(),
            keep: HashSet::new(),
            indices: HashMap::new(),
        });
        self.update_filter(true);
    }

    /// 一致する子を数え直して、行を作り直す。`jump` なら、いちばん良く一致した行へ移る。
    fn update_filter(&mut self, jump: bool) {
        let current = self.selected();
        if let Some(f) = &self.filter
            && !self.tree.owns(f.parent, f.parent_gen)
        {
            self.filter = None;
            return self.refresh(current);
        }
        let Some(f) = self.filter.as_mut() else { return };
        let mut m = NameMatcher::new(&f.query);
        f.keep.clear();
        f.indices.clear();
        let mut best: Option<(u32, NodeId)> = None;
        if let Children::Loaded(kids) = &self.tree.get(f.parent).children {
            for &k in kids {
                let n = self.tree.get(k);
                if !self.show_hidden && n.hidden {
                    continue;
                }
                if let Some((score, idx)) = m.matches(&n.name) {
                    f.keep.insert(k);
                    if !f.query.is_empty() {
                        f.indices.insert(k, idx);
                    }
                    if best.is_none_or(|(b, _)| score > b) {
                        best = Some((score, k));
                    }
                }
            }
        }
        let target = if !jump {
            current
        } else if f.query.is_empty() {
            f.origin
        } else {
            best.map(|b| b.1)
        };
        let parent = f.parent;
        self.refresh(target.or(Some(parent)));
    }

    /// 一致したものがあるか。
    pub fn filter_has_matches(&self) -> bool {
        self.filter.as_ref().is_some_and(|f| !f.keep.is_empty())
    }

    fn filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                let origin = self.filter.take().and_then(|f| f.origin);
                self.refresh(origin);
            }
            KeyCode::Enter => {
                if !self.filter_has_matches() {
                    return;
                }
                let sel = self.selected();
                self.filter = None;
                self.refresh(sel);
                self.handle(Action::Open);
            }
            KeyCode::Up if self.filter_has_matches() => self.move_in_folder(Step::By(-1), true),
            KeyCode::Down if self.filter_has_matches() => self.move_in_folder(Step::By(1), true),
            _ => {
                let Some(f) = self.filter.as_mut() else { return };
                if edit_text(&mut f.query, key) {
                    self.update_filter(true);
                }
            }
        }
    }

    // ── 下の階層まで探す検索 ──────────────────────

    fn start_search(&mut self) {
        let Some(folder) = self.current_folder() else { return };
        let base = self.tree.get(folder).path.clone();
        // 前の検索のあとの「メモリを返す」予約は取り消す（検索中に返す処理を走らせない）。
        self.trim_at = None;
        self.trims_left = 0;
        self.search = Some(DeepSearch::new(base, self.search_all));
    }

    /// 検索を閉じる。集めた一覧は捨て、少し待ってから（裏のスレッドが止まってから）メモリを OS に返す。
    fn end_search(&mut self) {
        self.search = None;
        self.schedule_trim(3);
    }

    /// 少し待ってから、使い終わったメモリを OS に返す（`times` 回、間をおいて）。予約が入っていれば多い方を残す。
    fn schedule_trim(&mut self, times: u8) {
        self.trim_at = Some(Instant::now() + Duration::from_millis(500));
        self.trims_left = self.trims_left.max(times);
    }

    /// 検索の裏の計算を進める。描き直しが要れば true。
    pub fn tick_search(&mut self) -> bool {
        self.search.as_mut().is_some_and(|s| s.tick())
    }

    fn search_key(&mut self, key: KeyEvent) {
        let Some(s) = self.search.as_mut() else { return };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.end_search(),
            KeyCode::Enter => {
                if let Some(p) = s.selected_path() {
                    self.end_search();
                    self.reveal(p);
                }
            }
            KeyCode::Up => s.move_selection(-1),
            KeyCode::Down => s.move_selection(1),
            KeyCode::PageUp => s.move_selection(-10),
            KeyCode::PageDown => s.move_selection(10),
            // Ctrl+H は端末によって Backspace と同じに届くので、Tab で切り替える（Alt+H も可）。
            KeyCode::Tab => {
                s.toggle_all();
                self.search_all = s.all;
            }
            KeyCode::Char('h') if ctrl || key.modifiers.contains(KeyModifiers::ALT) => {
                s.toggle_all();
                self.search_all = s.all;
            }
            _ => {
                let mut q = s.query.clone();
                if edit_text(&mut q, key) {
                    s.set_query(q);
                }
            }
        }
    }

    // ── 中身で検索（g）─────────────────────────────

    fn start_grep(&mut self) {
        let Some(folder) = self.current_folder() else { return };
        let base = self.tree.get(folder).path.clone();
        // 前の「メモリを返す」予約は取り消す（探している最中に返す処理を走らせない）。
        self.trim_at = None;
        self.trims_left = 0;
        self.grep = Some(crate::grep::ContentSearch::new(base, self.search_all));
        self.grep_seen = (0, false, 0);
    }

    /// 中身の検索を閉じる。少し待ってから（裏のスレッドが止まってから）メモリを OS に返す。
    fn end_grep(&mut self) {
        self.grep = None;
        self.schedule_trim(3);
    }

    /// 裏で見つかった物が増えた・探し終わったら true（描き直す）。
    pub fn tick_grep(&mut self) -> bool {
        let Some(g) = &self.grep else { return false };
        let now = (g.count(), g.scanning(), g.files());
        let changed = now != self.grep_seen;
        self.grep_seen = now;
        changed
    }

    fn grep_key(&mut self, key: KeyEvent) {
        let Some(g) = self.grep.as_mut() else { return };
        match key.code {
            KeyCode::Esc => self.end_grep(),
            KeyCode::Enter => {
                if let Some((path, line)) = g.selected_hit() {
                    self.end_grep();
                    self.preview_on = true;
                    self.grep_line = Some((path.clone(), line));
                    self.reveal(path);
                }
            }
            KeyCode::Up => g.move_selection(-1),
            KeyCode::Down => g.move_selection(1),
            KeyCode::PageUp => g.move_selection(-10),
            KeyCode::PageDown => g.move_selection(10),
            KeyCode::Tab => {
                g.toggle_all();
                self.search_all = g.all;
            }
            _ => {
                let mut q = g.query.clone();
                if edit_text(&mut q, key) {
                    g.set_query(q);
                }
            }
        }
    }

    /// `path` までツリーを開いて、そこへ移る。途中のフォルダは読み込みを待ちながら進む。
    pub fn reveal(&mut self, path: PathBuf) {
        self.tree.collapse_all();
        self.pending_reveal = Some(path);
        self.try_reveal();
    }

    fn try_reveal(&mut self) {
        let Some(path) = self.pending_reveal.clone() else { return };
        let root = self.tree.root;
        let Ok(rel) = path.strip_prefix(&self.tree.get(root).path) else {
            self.pending_reveal = None;
            self.flash("ツリーの外です");
            return;
        };
        let rel = rel.to_path_buf();
        let mut cur = root;
        for comp in rel.components() {
            let name = comp.as_os_str().to_string_lossy();
            self.tree.get_mut(cur).expanded = true;
            let next = match &self.tree.get(cur).children {
                Children::NotLoaded => None,
                Children::Loading => return,
                Children::Error(_) => {
                    self.pending_reveal = None;
                    self.flash("読み込めません");
                    return self.refresh(Some(cur));
                }
                Children::Loaded(kids) => {
                    match kids.iter().copied().find(|&k| self.tree.get(k).name == name) {
                        Some(k) => Some(k),
                        None => {
                            self.pending_reveal = None;
                            self.flash(format!("見つかりません: {}", path.display()));
                            return self.refresh(Some(cur));
                        }
                    }
                }
            };
            match next {
                Some(k) => cur = k,
                None => {
                    self.request_load(cur);
                    return;
                }
            }
        }
        self.pending_reveal = None;
        // 行き先かその途中が隠しファイルなら、隠しファイルを見せる。
        let mut n = Some(cur);
        while let Some(id) = n {
            if id == root {
                break;
            }
            if self.tree.get(id).hidden && !self.show_hidden {
                self.show_hidden = true;
                self.flash("隠しファイル: 表示");
            }
            n = self.tree.get(id).parent;
        }
        self.refresh(Some(cur));
        self.prefetch();
    }

    // ── プレビュー ─────────────────────────────

    /// プレビューに出すファイル（選んでいるのがファイルのときだけ）。
    fn preview_target(&self) -> Option<PathBuf> {
        let id = self.selected()?;
        if !matches!(self.rows[self.cursor].kind, RowKind::Node(_)) {
            return None;
        }
        let n = self.tree.get(id);
        let file = match n.kind {
            Kind::File => true,
            // リンクは、行き先がふつうのファイルのときだけ（名前付きパイプなどで止まらないように）。
            Kind::Symlink { to_dir: false } => std::fs::metadata(&n.path).is_ok_and(|m| m.is_file()),
            _ => false,
        };
        file.then(|| n.path.clone())
    }

    /// 届いたプレビューを受け取り、要るものを頼む。描き直しが要れば true。
    pub fn update_preview(&mut self) -> bool {
        let mut changed = false;
        let owner = self.selected().map(|id| self.tree.get(id).path.clone());
        if owner != self.preview_owner {
            self.preview_scroll = 0;
            self.preview_owner = owner.clone();
        }
        // 中身で検索して移ったときは、見つけた行が上から 4 行目あたりに来るよう送る（同じファイルの別の行でも）。
        // 移り終わったのに別の物を選んでいれば、捨てる（あとで急に送られないように）。
        if let Some((p, line)) = self.grep_line.take() {
            if owner.as_ref() == Some(&p) {
                self.preview_scroll = line.saturating_sub(4);
            } else if self.pending_reveal.is_some() {
                self.grep_line = Some((p, line));
            }
        }
        while let Ok((p, pv)) = self.previewer.rx.try_recv() {
            if self.asked_preview.as_ref() == Some(&p) {
                self.preview = Some((p, pv));
                changed = true;
            }
        }
        let want = if self.preview_on { self.preview_target() } else { None };
        // 選んでいない物のプレビューは放す（展開した画像は数 MB あるため）。画像なら、メモリも OS に返す。
        // フォルダを選んだ（want が None）ときは画像だけを放し、テキストなどは残す（戻ったときに読み直さないように）。
        if self.preview.as_ref().is_some_and(|(p, pv)| {
            want.as_ref() != Some(p) && (want.is_some() || !self.preview_on || matches!(pv, Preview::Image { .. }))
        }) {
            if let Some((_, Preview::Image { .. })) = self.preview.take() {
                self.schedule_trim(1);
            }
            if want.is_none() {
                self.asked_preview = None;
            }
        }
        if let Some(p) = &want
            && want != self.asked_preview {
                self.previewer.request(p.clone());
                self.asked_preview = want;
                changed = true;
            }
        changed
    }

    /// `path` のプレビュー（届いていれば）。
    pub fn preview_of(&self, path: &Path) -> Option<&Preview> {
        match &self.preview {
            Some((p, pv)) if p == path => Some(pv),
            _ => None,
        }
    }

    // ── ファイル操作 ─────────────────────────────

    /// 操作の対象：印があれば印の付いた物、なければカーソルの物（根は除く）。
    fn targets(&self) -> Vec<PathBuf> {
        if !self.marked.is_empty() {
            let mut v: Vec<PathBuf> = self.marked.keys().cloned().collect();
            v.sort();
            return v;
        }
        match self.rows.get(self.cursor).map(|r| &r.kind) {
            Some(RowKind::Node(id)) if *id != self.tree.root => vec![self.tree.get(*id).path.clone()],
            _ => Vec::new(),
        }
    }

    fn toggle_mark(&mut self) {
        let Some(RowKind::Node(id)) = self.rows.get(self.cursor).map(|r| r.kind.clone()) else { return };
        if id == self.tree.root {
            return;
        }
        let p = self.tree.get(id).path.clone();
        let is_dir = self.tree.get(id).is_dir_like();
        if self.marked.remove(&p).is_none() {
            self.marked.insert(p, is_dir);
        }
        // 付けたら次の行へ（端では止まる）。
        if self.siblings().len() > 1 {
            self.move_in_folder(Step::By(1), false);
        }
    }

    fn set_clipboard(&mut self, cut: bool) {
        let paths = self.targets();
        if paths.is_empty() {
            return;
        }
        let n = paths.len();
        // 前のコピー・切り取りが置き換わるときは知らせる（黙って消えないように）。
        let note = match &self.clipboard {
            Some(c) if c.paths != paths || c.cut != cut => {
                if c.cut { "（前の切り取りは解除）" } else { "（前のコピーは解除）" }
            }
            _ => "",
        };
        self.clipboard = Some(Clip { cut, paths });
        self.marked.clear();
        if cut {
            self.flash(format!("{n} 件切り取りました。移したい場所で v を押すと移動できます{note}"));
        } else {
            self.flash(format!("コピー: {n} 件{note}"));
        }
    }

    /// 貼り付け・新規作成の行き先：カーソルが開いているフォルダの上ならその中、ほかは今いるフォルダ。
    fn target_folder(&self) -> Option<NodeId> {
        if let Some(RowKind::Node(id)) = self.rows.get(self.cursor).map(|r| &r.kind) {
            let n = self.tree.get(*id);
            if n.is_dir_like() && n.expanded {
                return Some(*id);
            }
        }
        self.current_folder()
    }

    fn paste(&mut self) {
        let Some(clip) = self.clipboard.clone() else {
            return self.flash("貼り付ける物がありません");
        };
        let Some(folder) = self.target_folder() else { return };
        let dest_dir = self.tree.get(folder).path.clone();
        if clip.cut {
            // 切り取った物を動かす前に確かめる。
            let to = self.tree.get(folder).name.clone();
            self.confirm = Some(Confirm {
                title: "移動",
                detail: format!("{} → {to}", names_brief(&clip.paths)),
                action: ConfirmAction::Submit(Op::Move { srcs: clip.paths, dest_dir }),
                danger: false,
                note: None,
            });
        } else {
            self.submit(Op::Copy { srcs: clip.paths, dest_dir });
        }
    }

    /// コピー（y・x）した物を指すシンボリックリンクを、今いるフォルダに作る。
    fn paste_link(&mut self) {
        let Some(clip) = self.clipboard.clone() else {
            return self.flash("先に y でリンク先を選んでください");
        };
        let Some(folder) = self.target_folder() else { return };
        let dest_dir = self.tree.get(folder).path.clone();
        self.submit(Op::Link { srcs: clip.paths, dest_dir });
    }

    /// 選んだ物（なければカーソルの物）のパスを、デスクトップのクリップボードへ。複数なら 1 行に 1 つ。
    fn copy_path(&mut self) {
        let mut paths = self.targets();
        if paths.is_empty()
            && let Some(RowKind::Node(id)) = self.rows.get(self.cursor).map(|r| &r.kind)
        {
            paths.push(self.tree.get(*id).path.clone());
        }
        if paths.is_empty() {
            return;
        }
        let text: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        crate::clipboard::copy(&text.join("\n"), !self.admin);
        if paths.len() == 1 {
            let shown = pretty(&text[0], &self.home.to_string_lossy());
            self.flash(format!("パスをコピー: {shown}"));
        } else {
            self.flash(format!("パスをコピー: {} 件", paths.len()));
        }
    }

    /// 選んだ物（なければカーソルの物）を圧縮する。名前を聞く（既定は「名前.zip」）。
    fn start_compress(&mut self) {
        let srcs = self.targets();
        if srcs.is_empty() {
            return;
        }
        let Some(mut folder) = self.target_folder() else { return };
        // 開いているフォルダそのものを圧縮するときは、その中ではなく隣（親）に作る。
        if srcs.iter().any(|s| crate::fileops::is_inside(&self.tree.get(folder).path, s))
            && let Some(f) = self.current_folder()
        {
            folder = f;
            if srcs.iter().any(|s| crate::fileops::is_inside(&self.tree.get(folder).path, s))
                && let Some(p) = self.tree.get(folder).parent
            {
                folder = p;
            }
        }
        let at = self.tree.get(folder).path.clone();
        let base = if srcs.len() == 1 {
            srcs[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            self.tree.get(folder).name.clone()
        };
        let base = if base.is_empty() || base.contains('/') { "圧縮".to_string() } else { base };
        let cursor = base.chars().count();
        self.name_input = Some(Prompt {
            kind: PromptKind::Compress { srcs, at },
            input: LineInput { text: format!("{base}.zip"), cursor },
        });
    }

    /// カーソルの圧縮ファイルを、同じフォルダの中の新しいフォルダへ展開する。
    fn extract_here(&mut self) {
        let Some(RowKind::Node(id)) = self.rows.get(self.cursor).map(|r| r.kind.clone()) else { return };
        let n = self.tree.get(id);
        if n.is_dir_like() || crate::archive::format_of(&n.path).is_none() {
            return self.flash("圧縮ファイルではありません（対応: .zip・.tar.gz・.tar.xz・.tar.zst・.tar）");
        }
        let Some(dest_dir) = n.path.parent().map(Path::to_path_buf) else { return };
        let archive = n.path.clone();
        self.submit(Op::Extract { archive, dest_dir });
    }

    fn submit(&mut self, op: Op) {
        self.running += 1;
        self.ops.submit(op);
    }

    fn start_rename(&mut self) {
        let Some(RowKind::Node(id)) = self.rows.get(self.cursor).map(|r| r.kind.clone()) else { return };
        if id == self.tree.root {
            return;
        }
        let n = self.tree.get(id);
        let name = n.name.clone();
        // カーソルは拡張子の前に置く（フォルダと「.」で始まる名前は末尾）。
        let chars: Vec<char> = name.chars().collect();
        let cursor = match name.rfind('.') {
            Some(i) if i > 0 && !n.is_dir_like() => name[..i].chars().count(),
            _ => chars.len(),
        };
        self.name_input = Some(Prompt {
            kind: PromptKind::Rename { from: n.path.clone() },
            input: LineInput { text: name, cursor },
        });
    }

    fn start_new(&mut self, dir: bool) {
        let Some(folder) = self.target_folder() else { return };
        let at = self.tree.get(folder).path.clone();
        let kind = if dir { PromptKind::NewDir { at } } else { PromptKind::NewFile { at } };
        self.name_input = Some(Prompt { kind, input: LineInput::default() });
    }

    fn prompt_key(&mut self, key: KeyEvent) {
        let Some(p) = self.name_input.as_mut() else { return };
        match key.code {
            KeyCode::Esc => self.name_input = None,
            KeyCode::Enter => {
                let Some(p) = self.name_input.take() else { return };
                if matches!(p.kind, PromptKind::Connect) {
                    return self.add_connection(p);
                }
                let name = p.input.text.trim().to_string();
                if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                    self.flash("使えない名前です");
                    self.name_input = Some(p);
                    return;
                }
                match p.kind {
                    PromptKind::Rename { from } => {
                        let to = from.with_file_name(&name);
                        if to != from {
                            let old = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            self.confirm = Some(Confirm {
                                title: "名前の変更",
                                detail: format!("{old} → {name}"),
                                action: ConfirmAction::Submit(Op::Rename { from, to }),
                                danger: false,
                                note: None,
                            });
                        }
                    }
                    PromptKind::NewFile { at } => self.submit(Op::CreateFile { path: at.join(&name) }),
                    PromptKind::NewDir { at } => self.submit(Op::CreateDir { path: at.join(&name) }),
                    PromptKind::Compress { srcs, at } => {
                        if crate::archive::format_of(Path::new(&name)).is_none() {
                            self.flash("形式が分かりません（対応: .zip・.tar.gz・.tar.xz・.tar.zst・.tar）");
                            self.name_input = Some(Prompt { kind: PromptKind::Compress { srcs, at }, input: p.input });
                            return;
                        }
                        self.submit(Op::Compress { srcs, dest: at.join(&name) });
                    }
                    PromptKind::Connect => {}
                }
            }
            _ => {
                p.input.edit(key);
            }
        }
    }

    fn ask_trash(&mut self) {
        let paths = self.targets();
        if !paths.is_empty() {
            self.confirm = Some(Confirm {
                title: "ゴミ箱へ",
                detail: names_brief(&paths),
                action: ConfirmAction::Submit(Op::Trash { paths }),
                danger: true,
                note: None,
            });
        }
    }

    fn confirm_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter | KeyCode::Char('y') => {
                let Some(c) = self.confirm.take() else { return };
                match c.action {
                    ConfirmAction::Submit(op) => {
                        match &op {
                            Op::Trash { paths } => {
                                for p in paths {
                                    self.marked.remove(p);
                                }
                            }
                            Op::Move { .. } => self.clipboard = None,
                            _ => {}
                        }
                        self.submit(op);
                    }
                    ConfirmAction::Then(next) => self.confirm = Some(*next),
                    ConfirmAction::Admin(p) => self.pending_admin = Some(p),
                    ConfirmAction::Mount(dev) => self.start_mount(dev),
                    ConfirmAction::Eject(dev) => self.start_eject(dev),
                    ConfirmAction::Undo => {
                        if let Some(u) = self.undo_stack.pop() {
                            self.submit(Op::Undo(u));
                        }
                    }
                }
            }
            KeyCode::Esc | KeyCode::Char('n') => self.confirm = None,
            _ => {}
        }
    }

    fn undo(&mut self) {
        let Some(u) = self.undo_stack.last() else {
            return self.flash("元に戻せる操作がありません");
        };
        let detail = match u {
            Undo::TrashCreated { paths } => format!("作った {} をゴミ箱へ", names_brief(paths)),
            Undo::MoveBack { pairs } => {
                let cur: Vec<PathBuf> = pairs.iter().map(|(c, _)| c.clone()).collect();
                format!("{} を元の場所へ", names_brief(&cur))
            }
            Undo::Restore { originals, .. } => format!("{} をゴミ箱から戻す", names_brief(originals)),
        };
        self.confirm = Some(Confirm { title: "元に戻す", detail, action: ConfirmAction::Undo, danger: false, note: None });
    }

    /// 操作係からの知らせを受け取る。描き直しが要れば true。
    pub fn update_ops(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.ops.rx.try_recv() {
            changed = true;
            match ev {
                fileops::Event::Progress { done, total, current } => {
                    self.progress = Some((current, done, total));
                }
                fileops::Event::Done(out) => {
                    self.running = self.running.saturating_sub(1);
                    if self.running == 0 {
                        self.progress = None;
                    }
                    if let Some(u) = out.undo {
                        self.undo_stack.push(u);
                        if self.undo_stack.len() > 50 {
                            self.undo_stack.remove(0);
                        }
                    }
                    let label = if out.label.is_empty() { "失敗".to_string() } else { out.label.clone() };
                    let msg = match out.errors.first() {
                        None => label,
                        Some(e) if out.label.is_empty() => format!("失敗: {e}"),
                        Some(e) if out.errors.len() == 1 => format!("{label} · 失敗: {e}"),
                        Some(e) => format!("{label} · 失敗 {} 件: {e} …", out.errors.len()),
                    };
                    self.flash(msg);
                    if let Some(p) = out.created.first() {
                        self.pending_select = Some(p.clone());
                    }
                    // 消えた物の印は外す。
                    self.marked.retain(|p, _| p.symlink_metadata().is_ok());
                    // コピー・切り取りした物も、なくなった物は外す（ゴミ箱へ送った・名前を変えたなど）。
                    if let Some(c) = &mut self.clipboard {
                        c.paths.retain(|p| p.symlink_metadata().is_ok());
                        if c.paths.is_empty() {
                            self.clipboard = None;
                        }
                    }
                    self.reload_all();
                    // ゴミ箱の窓が開いていれば、中身を出し直す。
                    if matches!(self.list.as_ref().map(|l| &l.kind), Some(ListKind::Trash(_))) {
                        self.open_trash();
                    }
                }
            }
        }
        changed
    }

    /// フォルダの下（中の中も含む）にある、印の付いたフォルダ・ファイルと、切り取り中の物の数。
    pub fn marks_under(&self, dir: &Path) -> (usize, usize, usize) {
        let inside = |p: &Path| p != dir && p.starts_with(dir);
        let (mut folders, mut files) = (0, 0);
        for (p, &is_dir) in &self.marked {
            if inside(p) {
                if is_dir { folders += 1 } else { files += 1 }
            }
        }
        let cut = self
            .clipboard
            .as_ref()
            .filter(|c| c.cut)
            .map_or(0, |c| c.paths.iter().filter(|p| inside(p)).count());
        (folders, files, cut)
    }

    /// 印が付いているか。
    pub fn is_marked(&self, path: &Path) -> bool {
        self.marked.contains_key(path)
    }

    /// 切り取り中か。
    pub fn is_cut(&self, path: &Path) -> bool {
        self.clipboard
            .as_ref()
            .is_some_and(|c| c.cut && c.paths.iter().any(|p| p == path))
    }

    // ── 自動更新 ───────────────────────────────

    /// 見張るフォルダを合わせ、中が変わったフォルダを読み直す。
    pub fn update_watch(&mut self) {
        let root = self.tree.root;
        if self.watch_dirty {
            self.watch_dirty = false;
            let want: HashSet<PathBuf> = self
                .tree
                .expanded_under(root)
                .into_iter()
                .filter(|&id| matches!(self.tree.get(id).children, Children::Loaded(_)))
                .map(|id| self.tree.get(id).path.clone())
                .chain(self.other_dirs())
                .collect();
            self.watcher.sync(&want);
        }
        let changed = self.watcher.take_changed();
        if changed.is_empty() {
            return;
        }
        for id in self.tree.expanded_under(root) {
            if changed.contains(&self.tree.get(id).path) {
                self.request_reload(id);
            }
        }
        if self.other.is_some() {
            self.swap_pane();
            let root = self.tree.root;
            for id in self.tree.expanded_under(root) {
                if changed.contains(&self.tree.get(id).path) {
                    self.request_reload(id);
                }
            }
            self.swap_pane();
        }
        // 選んでいるファイルが書き換わったかもしれないので、プレビューも読み直す。
        self.asked_preview = None;
    }

    // ── 場所へ移る（ブックマーク・ターミナルから戻ったとき）─────

    /// `path` へ移る。今のツリーの中ならそこまで開き、外なら `path` を固定にする。
    fn go_to_path(&mut self, path: PathBuf) {
        let root_path = self.tree.get(self.tree.root).path.clone();
        if path.starts_with(&root_path) {
            if path == root_path {
                let root = self.tree.root;
                self.refresh(Some(root));
            } else {
                self.reveal(path);
            }
        } else {
            self.reset_tree(&path);
            let root = self.tree.root;
            self.request_load(root);
            self.refresh(Some(root));
        }
    }

    /// 終わるときの場所（選んでいるフォルダ。ファイルならその親）。
    pub fn exit_dir(&self) -> PathBuf {
        let id = self.selected_dir().unwrap_or(self.tree.root);
        self.tree.get(id).path.clone()
    }

    // ── 一覧の窓（ゴミ箱・ブックマーク）────────────────

    fn open_trash(&mut self) {
        match trash::os_limited::list() {
            Ok(mut items) => {
                items.sort_by_key(|it| std::cmp::Reverse(it.time_deleted));
                let home = self.home.to_string_lossy().into_owned();
                let rows: Vec<ListRow> = items
                    .iter()
                    .map(|it| {
                        let when = chrono::DateTime::from_timestamp(it.time_deleted, 0)
                            .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                            .unwrap_or_default();
                        let from = pretty(&it.original_parent.to_string_lossy(), &home);
                        ListRow { title: it.name.to_string_lossy().into_owned(), detail: format!("{from}  {when}") }
                    })
                    .collect();
                let keep = match &self.list {
                    Some(l) if matches!(l.kind, ListKind::Trash(_)) => l.selected.min(rows.len().saturating_sub(1)),
                    _ => 0,
                };
                self.list = Some(ListView { kind: ListKind::Trash(items), rows, selected: keep, offset: 0, picked: HashSet::new() });
            }
            Err(e) => self.flash(format!("ゴミ箱を開けません: {e}")),
        }
    }

    fn open_bookmarks(&mut self) {
        let home = self.home.to_string_lossy().into_owned();
        let rows = self
            .bookmarks
            .iter()
            .map(|p| ListRow {
                title: p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into()),
                detail: pretty(&p.to_string_lossy(), &home),
            })
            .collect();
        let keep = match &self.list {
            Some(l) if matches!(l.kind, ListKind::Bookmarks) => l.selected,
            _ => 0,
        };
        self.list = Some(ListView { kind: ListKind::Bookmarks, rows, selected: keep, offset: 0, picked: HashSet::new() });
    }

    fn add_bookmark(&mut self) {
        if self.admin {
            return self.flash("root 権限では読み取りのみ");
        }
        let Some(id) = self.selected_dir() else { return };
        let p = self.tree.get(id).path.clone();
        let name = self.tree.get(id).name.clone();
        if self.bookmarks.contains(&p) {
            return self.flash(format!("追加済み: {name}"));
        }
        self.bookmarks.push(p);
        match config::save_bookmarks(&self.bookmarks) {
            Ok(()) => self.flash(format!("ブックマークに追加: {name}")),
            Err(e) => self.flash(format!("ブックマークを保存できません: {e}")),
        }
    }

    fn list_key(&mut self, key: KeyEvent) {
        let Some(l) = self.list.as_mut() else { return };
        let n = l.rows.len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.list = None,
            KeyCode::Char('i') if matches!(l.kind, ListKind::Info) => self.list = None,
            // 詳しい情報の窓は、閉じるほかに動きはない。
            _ if matches!(l.kind, ListKind::Info) => {}
            // デバイス：u で安全に取り外す（確認あり）。
            KeyCode::Char('u') if n > 0 && matches!(l.kind, ListKind::Devices(..)) => {
                let ListKind::Devices(_, devs) = &l.kind else { return };
                let (dev, removable) = devs[l.selected.min(n - 1)].clone();
                let name = l.rows[l.selected.min(n - 1)].title.clone();
                if !removable {
                    return self.flash("内蔵のストレージは取り外せません");
                }
                if self.admin {
                    return self.flash("root 権限では読み取りのみ");
                }
                self.list = None;
                let phone = dev.starts_with(PHONE_PREFIX);
                self.confirm = Some(Confirm {
                    title: "安全に取り外す",
                    detail: if phone { name } else { format!("{name}（{dev}）") },
                    action: ConfirmAction::Eject(dev),
                    danger: false,
                    note: Some(if phone {
                        "スマホのファイルのマウントを外す"
                    } else {
                        "同じディスクの全ての区画をアンマウントして電源を切る"
                    }),
                });
            }
            KeyCode::Up | KeyCode::Char('t') if n > 0 => l.selected = (l.selected + n - 1) % n,
            KeyCode::Down | KeyCode::Char('d') if n > 0 => l.selected = (l.selected + 1) % n,
            // ゴミ箱：m で選択、A で全て選択（全て選んであれば全て解除）。
            KeyCode::Char('m') if n > 0 && matches!(l.kind, ListKind::Trash(_)) => {
                let i = l.selected.min(n - 1);
                if !l.picked.remove(&i) {
                    l.picked.insert(i);
                }
                l.selected = (i + 1).min(n - 1);
            }
            KeyCode::Char('A') if n > 0 && matches!(l.kind, ListKind::Trash(_)) => {
                if l.picked.len() == n {
                    l.picked.clear();
                } else {
                    l.picked = (0..n).collect();
                }
            }
            // ゴミ箱：完全に削除（確認を 2 回）。
            KeyCode::Char('D') | KeyCode::Delete if n > 0 && matches!(l.kind, ListKind::Trash(_)) => {
                let ListKind::Trash(items) = &l.kind else { return };
                let chosen = picked_items(items, &l.picked, l.selected.min(n - 1));
                let names: Vec<PathBuf> = chosen.iter().map(|it| PathBuf::from(&it.name)).collect();
                let count = chosen.len();
                let second = Confirm {
                    title: "完全に削除",
                    detail: format!("{count} 件は元に戻せません"),
                    action: ConfirmAction::Submit(Op::PurgeItems(chosen)),
                    danger: true,
                    note: None,
                };
                self.confirm = Some(Confirm {
                    title: "完全に削除",
                    detail: names_brief(&names),
                    action: ConfirmAction::Then(Box::new(second)),
                    danger: true,
                    note: None,
                });
            }
            KeyCode::Enter if n > 0 => {
                let i = l.selected.min(n - 1);
                match &l.kind {
                    ListKind::Trash(items) => {
                        let chosen = picked_items(items, &l.picked, i);
                        let detail = if chosen.len() == 1 {
                            let to = pretty(&chosen[0].original_parent.to_string_lossy(), &self.home.to_string_lossy());
                            format!("{} → {to}", chosen[0].name.to_string_lossy())
                        } else {
                            let names: Vec<PathBuf> = chosen.iter().map(|it| PathBuf::from(&it.name)).collect();
                            format!("{} を元の場所へ", names_brief(&names))
                        };
                        self.confirm = Some(Confirm {
                            title: "ゴミ箱から戻す",
                            detail,
                            action: ConfirmAction::Submit(Op::RestoreItems(chosen)),
                            danger: false,
                            note: None,
                        });
                    }
                    ListKind::Info => {}
                    ListKind::Open(choices, path) => {
                        let (c, p) = (choices[i].clone(), path.clone());
                        self.list = None;
                        self.launch(c, p);
                    }
                    ListKind::Devices(targets, _) => {
                        let t = targets[i].clone();
                        self.list = None;
                        self.open_device(t);
                    }
                    ListKind::Network(places) => {
                        let p = places[i].clone();
                        self.list = None;
                        self.open_place(p);
                    }
                    ListKind::Bookmarks => {
                        let p = self.bookmarks[i].clone();
                        self.list = None;
                        if p.is_dir() {
                            self.go_to_path(p);
                        } else {
                            self.flash(format!("見つかりません: {}", p.display()));
                        }
                    }
                }
            }
            // 開くアプリは 1〜9 で、その番号のアプリですぐ開く。
            KeyCode::Char(c @ '1'..='9') if matches!(l.kind, ListKind::Open(..)) => {
                let i = c as usize - '1' as usize;
                if let ListKind::Open(choices, path) = &l.kind
                    && let Some(ch) = choices.get(i).cloned()
                {
                    let p = path.clone();
                    self.list = None;
                    self.launch(ch, p);
                }
            }
            // ブックマークは 1〜9 で、その番号へすぐ移る。
            KeyCode::Char(c @ '1'..='9') if matches!(l.kind, ListKind::Bookmarks) => {
                let i = c as usize - '1' as usize;
                if let Some(p) = self.bookmarks.get(i).cloned() {
                    self.list = None;
                    if p.is_dir() {
                        self.go_to_path(p);
                    } else {
                        self.flash(format!("見つかりません: {}", p.display()));
                    }
                }
            }
            KeyCode::Char('a') if matches!(l.kind, ListKind::Network(_)) => {
                self.list = None;
                self.name_input = Some(Prompt { kind: PromptKind::Connect, input: LineInput { text: "smb://".into(), cursor: 6 } });
            }
            KeyCode::Char('D') | KeyCode::Delete if n > 0 && matches!(l.kind, ListKind::Network(_)) => {
                let ListKind::Network(places) = &l.kind else { return };
                match &places[l.selected.min(n - 1)].kind {
                    crate::network::PlaceKind::Saved { file, .. } => {
                        let file = file.clone();
                        match crate::network::remove_saved(&crate::network::saved_dir(), &file) {
                            Ok(()) => {
                                self.flash("削除しました");
                                self.refresh_network();
                            }
                            Err(e) => self.flash(format!("削除できません: {e}")),
                        }
                    }
                    _ => self.flash("削除できるのは保存した接続先だけです"),
                }
            }
            KeyCode::Char('D') | KeyCode::Delete if n > 0 && matches!(l.kind, ListKind::Bookmarks) => {
                if self.admin {
                    return self.flash("root 権限では読み取りのみ");
                }
                let i = l.selected.min(n - 1);
                self.bookmarks.remove(i);
                if let Err(e) = config::save_bookmarks(&self.bookmarks) {
                    self.flash(format!("ブックマークを保存できません: {e}"));
                }
                self.open_bookmarks();
                if let Some(l) = self.list.as_mut() {
                    l.selected = l.selected.min(l.rows.len().saturating_sub(1));
                }
            }
            _ => {}
        }
    }

    // ── タブ ───────────────────────────────────

    fn snapshot(&self) -> TabSnap {
        TabSnap {
            root: self.tree.get(self.tree.root).path.clone(),
            cursor: self.selected().map(|id| self.tree.get(id).path.clone()),
        }
    }

    fn load_tab(&mut self, snap: TabSnap) {
        self.reset_tree(&snap.root);
        let root = self.tree.root;
        self.request_load(root);
        self.refresh(Some(root));
        if let Some(c) = snap.cursor.filter(|c| *c != snap.root) {
            self.reveal(c);
        }
    }

    fn new_tab(&mut self) {
        let snap = self.snapshot();
        self.tabs[self.active_tab] = snap.clone();
        self.tabs.insert(self.active_tab + 1, snap);
        self.active_tab += 1;
        self.flash(format!("新しいタブ（{}/{}）", self.active_tab + 1, self.tabs.len()));
    }

    fn close_tab(&mut self) {
        if self.tabs.len() == 1 {
            return self.flash("最後のタブは閉じられません");
        }
        self.tabs.remove(self.active_tab);
        self.active_tab = self.active_tab.min(self.tabs.len() - 1);
        let snap = self.tabs[self.active_tab].clone();
        self.load_tab(snap);
    }

    fn switch_tab(&mut self, forward: bool) {
        let n = self.tabs.len();
        if n == 1 {
            return;
        }
        self.tabs[self.active_tab] = self.snapshot();
        self.active_tab = if forward { (self.active_tab + 1) % n } else { (self.active_tab + n - 1) % n };
        let snap = self.tabs[self.active_tab].clone();
        self.load_tab(snap);
    }

    fn go_tab(&mut self, n: usize) {
        if n >= self.tabs.len() || n == self.active_tab {
            return;
        }
        self.tabs[self.active_tab] = self.snapshot();
        self.active_tab = n;
        let snap = self.tabs[n].clone();
        self.load_tab(snap);
    }

    /// タブの名前（そのタブで今いるフォルダの名前）。
    pub fn tab_labels(&self) -> Vec<String> {
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if i == self.active_tab {
                    let id = self.current_folder().unwrap_or(self.tree.root);
                    name(&self.tree.get(id).path)
                } else {
                    match &t.cursor {
                        Some(c) if *c != t.root => name(c.parent().unwrap_or(c)),
                        _ => name(&t.root),
                    }
                }
            })
            .collect()
    }

    // ── プレビューのスクロール（[・]）──────────────────

    /// プレビューに出す行の数（テキストの行、フォルダなら中身の数）。
    fn preview_len(&self) -> usize {
        let Some(id) = self.selected() else { return 0 };
        let n = self.tree.get(id);
        if n.is_dir_like() {
            return match &n.children {
                Children::Loaded(k) => k.iter().filter(|&&k| self.show_hidden || !self.tree.get(k).hidden).count(),
                _ => 0,
            };
        }
        match self.preview_of(&n.path) {
            Some(Preview::Text { lines, .. }) => lines.len(),
            Some(Preview::Archive { entries, .. }) => entries.len(),
            _ => 0,
        }
    }

    /// 半ページずつ動かす。端で止める。
    fn scroll_preview(&mut self, down: bool) {
        if !self.preview_on {
            return self.flash("プレビューは閉じています（p）");
        }
        // 見出しの 2 行を除いた高さ。
        let room = self.preview_height.saturating_sub(2).max(1);
        // フォルダ（ls の形）は 1 列ずつ、テキストは半ページずつ。
        let dir = self.selected().is_some_and(|id| self.tree.get(id).is_dir_like());
        let step = if dir { room.saturating_sub(1).max(1) } else { (room / 2).max(1) };
        // フォルダは列の頭まで送れるように（最後の列が見られるように）。
        let len = self.preview_len();
        let max = if dir { if len > step { ((len - 1) / step) * step } else { 0 } } else { len.saturating_sub(room) };
        self.preview_scroll = if down { (self.preview_scroll + step).min(max) } else { self.preview_scroll.saturating_sub(step) };
    }

    // ── 外部ストレージ・デバイス（e・E）───────────────────

    /// `e`：取り外せるストレージを開く。1 つだけならすぐ開き（マウントしていなければ確かめてマウント）、
    /// 2 つ以上なら一覧を出す。
    fn open_external(&mut self) {
        let devs = match crate::devices::list() {
            Ok(d) => d,
            Err(e) => return self.flash(format!("デバイスを読み込めません: {e}")),
        };
        let ext: Vec<_> = devs.into_iter().filter(|d| d.removable).collect();
        let phones = if self.admin { Vec::new() } else { crate::kdeconnect::list() };
        match ext.len() + phones.len() {
            0 => self.flash("外部ストレージはありません"),
            1 if !phones.is_empty() => self.open_device(DevTarget::Phone(phones[0].id.clone())),
            1 => {
                let d = &ext[0];
                let t = match d.mountpoints.first() {
                    Some(m) => DevTarget::Open(m.clone()),
                    None => DevTarget::Mount(d.dev.clone(), d.name()),
                };
                self.open_device(t);
            }
            _ => self.open_devices(true),
        }
    }

    /// デバイスの一覧（`only_removable` なら取り外せる物だけ）。マウントしている場所ごとに 1 行。
    fn open_devices(&mut self, only_removable: bool) {
        let devs = match crate::devices::list() {
            Ok(d) => d,
            Err(e) => return self.flash(format!("デバイスを読み込めません: {e}")),
        };
        let home = self.home.to_string_lossy().into_owned();
        // (名前, 場所, そのほか, 行き先)。場所の列の幅をそろえる。
        let mut items = Vec::new();
        let mut devs_of_rows = Vec::new();
        for d in devs.iter().filter(|d| d.removable || !only_removable) {
            let kind = if d.removable { "外部" } else { "内蔵" };
            let info = format!("{kind} · {} · {} · {}", d.size, d.fstype, d.dev);
            if d.mountpoints.is_empty() {
                items.push((d.name(), "未マウント".to_string(), info.clone(), DevTarget::Mount(d.dev.clone(), d.name())));
                devs_of_rows.push((d.dev.clone(), d.removable));
            }
            for m in &d.mountpoints {
                items.push((d.name(), pretty(&m.to_string_lossy(), &home), info.clone(), DevTarget::Open(m.clone())));
                devs_of_rows.push((d.dev.clone(), d.removable));
            }
        }
        // KDE Connect でつないでいるスマホなど（root 権限では出さない）。
        if !self.admin {
            for p in crate::kdeconnect::list() {
                items.push((p.name.clone(), "スマホ".to_string(), "KDE Connect".to_string(), DevTarget::Phone(p.id.clone())));
                devs_of_rows.push((format!("{}{}", PHONE_PREFIX, p.id), true));
            }
        }
        use unicode_width::UnicodeWidthStr;
        let w = items.iter().map(|i| i.1.width()).max().unwrap_or(0);
        let mut rows = Vec::new();
        let mut targets = Vec::new();
        for (name, place, info, t) in items {
            let pad = " ".repeat(w - place.width());
            rows.push(ListRow { title: name, detail: format!("{place}{pad}   {info}") });
            targets.push(t);
        }
        self.list = Some(ListView { kind: ListKind::Devices(targets, devs_of_rows), rows, selected: 0, offset: 0, picked: HashSet::new() });
    }

    fn open_device(&mut self, t: DevTarget) {
        match t {
            DevTarget::Open(p) => {
                let shown = pretty(&p.to_string_lossy(), &self.home.to_string_lossy());
                self.go_to_path(p);
                self.flash(format!("移動: {shown}"));
            }
            DevTarget::Phone(id) => {
                if self.eject_rx.is_some() || self.mount_rx.is_some() {
                    return self.flash("ほかの取り外し・マウントの途中です");
                }
                let (tx, rx) = crossbeam_channel::bounded(1);
                std::thread::spawn(move || {
                    let _ = tx.send(crate::kdeconnect::mount(&id));
                });
                self.mount_rx = Some(rx);
                self.flash("スマホにつないでいます…");
            }
            DevTarget::Mount(dev, name) => {
                self.confirm = Some(Confirm {
                    title: "マウントして開く",
                    detail: format!("{name}（{dev}）"),
                    action: ConfirmAction::Mount(dev),
                    danger: false,
                    note: None,
                });
            }
        }
    }

    /// 裏のスレッドでマウントする（終わるまで画面を止めない）。
    fn start_mount(&mut self, dev: String) {
        if self.eject_rx.is_some() || self.mount_rx.is_some() {
            return self.flash("ほかの取り外し・マウントの途中です");
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(crate::devices::mount(&dev));
        });
        self.mount_rx = Some(rx);
        self.flash("マウント中…");
    }

    /// 裏のスレッドで取り外す。今いる場所がそのディスクの中なら、先にホームへ移る。
    fn start_eject(&mut self, dev: String) {
        if self.eject_rx.is_some() || self.mount_rx.is_some() {
            return self.flash("ほかの取り外し・マウントの途中です");
        }
        // KDE Connect の機器は、マウントを外すだけ。
        if let Some(id) = dev.strip_prefix(PHONE_PREFIX) {
            let home = self.home.clone();
            if self.tree.get(self.tree.root).path.to_string_lossy().contains(id) {
                self.go_to_path(home);
            }
            let id = id.to_string();
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.send(crate::kdeconnect::unmount(&id).map(|_| "スマホのファイルを閉じました".to_string()));
            });
            self.eject_rx = Some(rx);
            return self.flash("取り外しの準備中…");
        }
        let disk = crate::storage::disk_of(&dev);
        let mounts: Vec<PathBuf> = crate::devices::list()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| disk.is_some() && crate::storage::disk_of(&d.dev) == disk)
            .flat_map(|d| d.mountpoints)
            .collect();
        let root = self.tree.get(self.tree.root).path.clone();
        if mounts.iter().any(|m| root.starts_with(m)) {
            let home = self.home.clone();
            self.go_to_path(home);
        }
        // 分割のもう一方の区画がそのディスクの中なら閉じる（開いたままだと使用中で外せない）。
        if self.other.as_ref().and_then(|o| o.tree.as_ref()).is_some_and(|t| mounts.iter().any(|m| t.get(t.root).path.starts_with(m))) {
            self.other = None;
        }
        // このソフト自身の今いる場所（起動した場所）がそのディスクの中なら、ホームへ移す。
        if std::env::current_dir().is_ok_and(|c| mounts.iter().any(|m| c.starts_with(m))) {
            let _ = std::env::set_current_dir(&self.home);
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(crate::devices::eject(&dev).map(|disk| format!("取り外しました。{disk} を安全に抜けます")));
        });
        self.eject_rx = Some(rx);
        self.flash("取り外しの準備中…");
    }

    // ── ネットワーク（N）────────────────────────────

    /// ネットワークの窓を開く。保存した接続先とマウントしている物はすぐ出し、見つかったサーバーは裏で探して足す。
    fn open_network(&mut self) {
        let places = self.network_places(Vec::new());
        self.set_network_list(places, 0, 0);
        if self.found_rx.is_none() {
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.send(crate::network::discover(Duration::from_secs(3)));
            });
            self.found_rx = Some(rx);
        }
    }

    /// 保存した接続先・マウントしている物・見つかったサーバーの順に並べる。
    fn network_places(&self, found: Vec<crate::network::Place>) -> Vec<crate::network::Place> {
        let mut v = crate::network::load_saved(&crate::network::saved_dir());
        v.extend(crate::network::mounted());
        v.extend(found);
        v
    }

    fn set_network_list(&mut self, places: Vec<crate::network::Place>, selected: usize, offset: usize) {
        use crate::network::PlaceKind;
        let home = self.home.to_string_lossy().into_owned();
        let rows = places
            .iter()
            .map(|p| {
                let detail = match &p.kind {
                    PlaceKind::Saved { url, .. } => format!("保存 · {}", crate::network::strip_password(url)),
                    PlaceKind::Found { url, service } => format!("{service} · {url}"),
                    PlaceKind::Mounted { at, fstype, .. } => format!("マウント中 · {fstype} · {}", pretty(&at.to_string_lossy(), &home)),
                };
                ListRow { title: p.name.clone(), detail }
            })
            .collect();
        let selected = selected.min(places.len().saturating_sub(1));
        self.list = Some(ListView { kind: ListKind::Network(places), rows, selected, offset, picked: HashSet::new() });
    }

    /// 窓を開いたまま、一覧を読み直す（見つかったサーバーは残す）。
    fn refresh_network(&mut self) {
        let Some(ListView { kind: ListKind::Network(old), selected, offset, .. }) = &self.list else { return };
        let (selected, offset) = (*selected, *offset);
        let found: Vec<_> = old.iter().filter(|p| matches!(p.kind, crate::network::PlaceKind::Found { .. })).cloned().collect();
        let places = self.network_places(found);
        self.set_network_list(places, selected, offset);
    }

    /// 見つかったサーバーと、接続の結果を受け取る。描き直しが要れば true。
    pub fn update_network(&mut self) -> bool {
        let mut dirty = false;
        // 裏のスレッドが送らずに終わった（Disconnected）ときも、待つのをやめる。
        let found = match self.found_rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(f)) => Some(f),
            Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => Some(Vec::new()),
            _ => None,
        };
        if let Some(found) = found {
            self.found_rx = None;
            // 窓がまだ開いていれば足す。
            if let Some(ListView { kind: ListKind::Network(_), selected, offset, .. }) = &self.list {
                let (selected, offset) = (*selected, *offset);
                let places = self.network_places(found);
                self.set_network_list(places, selected, offset);
                dirty = true;
            }
        }
        let res = match self.connect_rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(r)) => Some(r),
            Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => Some(Err(String::new())),
            _ => None,
        };
        if let Some(res) = res {
            self.connect_rx = None;
            match res {
                Ok(p) => self.open_device(DevTarget::Open(p)),
                Err(e) if e.is_empty() => self.flash("接続できません"),
                Err(e) => self.flash(format!("接続できません: {e}")),
            }
            dirty = true;
        }
        dirty
    }

    fn open_place(&mut self, p: crate::network::Place) {
        use crate::network::PlaceKind;
        match p.kind {
            PlaceKind::Mounted { at, .. } => self.open_device(DevTarget::Open(at)),
            PlaceKind::Saved { url, .. } | PlaceKind::Found { url, .. } => self.start_connect(url),
        }
    }

    /// 裏のスレッドで接続する（パスワードの窓が出ることがあるので、画面は止めない）。
    fn start_connect(&mut self, url: String) {
        if self.connect_rx.is_some() {
            return self.flash("接続中…");
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(crate::network::connect(&url));
        });
        self.connect_rx = Some(rx);
        self.flash("接続中…");
    }

    /// 入力した URL を確かめ、保存して接続する。
    fn add_connection(&mut self, p: Prompt) {
        match crate::network::check_url(&p.input.text) {
            Err(e) => {
                self.flash(e);
                self.name_input = Some(p);
            }
            Ok(url) => match crate::network::save(&crate::network::saved_dir(), &url) {
                // 保存できなければ、接続はせずに理由を残す（「接続中…」で隠さない）。
                Err(e) => self.flash(format!("保存できません: {e}")),
                Ok(_) => self.start_connect(url),
            },
        }
    }

    /// マウントの結果を受け取る。描き直しが要れば true。
    pub fn update_mount(&mut self) -> bool {
        use crossbeam_channel::TryRecvError;
        if let Some(rx) = &self.eject_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.eject_rx = None;
                    match res {
                        Ok(msg) => self.flash(msg),
                        Err(e) => self.flash(format!("取り外せません: {e}")),
                    }
                    return true;
                }
                // 裏のスレッドが送らずに終わった。
                Err(TryRecvError::Disconnected) => self.eject_rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let Some(rx) = &self.mount_rx else { return false };
        let res = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Disconnected) => {
                self.mount_rx = None;
                return false;
            }
            Err(TryRecvError::Empty) => return false,
        };
        self.mount_rx = None;
        match res {
            Ok(p) => self.open_device(DevTarget::Open(p)),
            Err(e) => self.flash(format!("マウントできません: {e}")),
        }
        true
    }

    // ── 下の階層の合計サイズ（z・Z）─────────────────────

    /// 今いるフォルダの下の全ての階層を足し合わせ、大きさで並べる（`reverse` なら小さい順）。
    fn deep_size(&mut self, reverse: bool) {
        let Some(folder) = self.current_folder() else { return };
        let path = self.tree.get(folder).path.clone();
        let name = self.tree.get(folder).name.clone();
        self.sort.key = SortKey::Size;
        self.sort.reverse = reverse;
        self.sort.deep = true;
        // 前の計算の結果は捨てる（ノードに入れた値は残る）。
        self.deep_sizes.clear();
        self.apply_sort();
        self.size_job = self.sizer.start(path);
        self.sizing = Some(name);
        self.size_resort_due = false;
        self.size_keep_place = true;
        self.size_anchor = self.cursor;
        self.flash(format!("合計サイズを計算中（{}）", self.sort.describe()));
    }

    /// 計算の結果を受け取る。描き直しが要れば true。
    pub fn update_sizes(&mut self) -> bool {
        let mut got = crate::tree::DeepSizes::default();
        let mut done = None;
        while let Ok(ev) = self.sizer.rx.try_recv() {
            match ev {
                SizeEvent::Sizes { job, list } if job == self.size_job => {
                    for (p, size) in list {
                        got.insert(&p, size);
                    }
                }
                SizeEvent::Done { job, base, total, errors } if job == self.size_job => done = Some((base, total, errors)),
                _ => {}
            }
        }
        let mut changed = false;
        if !got.is_empty() {
            changed |= self.tree.set_deep_sizes(&got);
            if let Some(t) = self.other.as_mut().and_then(|o| o.tree.as_mut()) {
                changed |= t.set_deep_sizes(&got);
            }
            self.deep_sizes.extend(got);
            self.size_resort_due = true;
        }
        let by_size = self.sort.deep;
        if let Some((base, total, errors)) = done {
            self.sizing = None;
            // 計算の係が使った物（たくさんのパスなど）を OS に返す。
            self.schedule_trim(1);
            if by_size {
                self.resort_while_sizing();
            }
            let name = base.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
            let mut msg = format!("合計サイズ: {name} {}", crate::ui::human_size(total));
            if errors > 0 {
                msg.push_str(&format!(" · 読めないフォルダ {errors} 件"));
            }
            self.flash(msg);
            return true;
        }
        // 計算の途中も、0.5 秒ごとに並べ直す（直下のフォルダの合計が出るたびに順番が分かる）。
        if self.size_resort_due && by_size && self.size_sorted_at.elapsed() >= Duration::from_millis(500) {
            self.size_resort_due = false;
            self.size_sorted_at = Instant::now();
            self.resort_while_sizing();
            changed = true;
        }
        // 数えた件数を 0.25 秒ごとに出し直す。
        if self.sizing.is_some() && self.size_drawn_at.elapsed() >= Duration::from_millis(250) {
            self.size_drawn_at = Instant::now();
            changed = true;
        }
        changed
    }

    /// 計算の途中・終わりの並べ直し。
    fn resort_while_sizing(&mut self) {
        if self.cursor != self.size_anchor {
            self.size_keep_place = false;
        }
        self.resort(self.size_keep_place);
        self.size_anchor = self.cursor;
    }

    /// 画面に見えている行（とその前後）のうち、まだ読み込んでいないフォルダの項目の数を数えるよう頼む。
    /// 届いた数を取り込む。描き直しが要れば true。
    pub fn update_counts(&mut self) -> bool {
        let key = (self.offset, self.rows.len(), self.active_top);
        if self.counts_dirty || key != self.counts_key {
            self.counts_dirty = false;
            self.counts_key = key;
            self.request_counts();
            if self.other.is_some() {
                self.swap_pane();
                self.request_counts();
                self.swap_pane();
            }
        }
        let mut changed = false;
        while let Ok((id, generation, c)) = self.counter.rx.try_recv() {
            if self.tree.owns(id, generation) {
                changed |= self.tree.set_count(id, generation, c);
            } else if let Some(t) = self.other.as_mut().and_then(|o| o.tree.as_mut()) {
                changed |= t.set_count(id, generation, c);
            }
        }
        changed
    }

    /// 操作中の区画の、見えている範囲の前後 20 行から、数える物を頼む。
    fn request_counts(&mut self) {
        const MARGIN: usize = 20;
        let f = self.focus();
        let start = self.offset.saturating_sub(MARGIN);
        let end = (self.offset + self.view_height + MARGIN).min(f.visible.len());
        for &r in f.visible.get(start..end).unwrap_or(&[]) {
            let RowKind::Node(id) = self.rows[r].kind else { continue };
            let n = self.tree.get(id);
            if n.is_dir_like() && !n.count_asked && !matches!(n.children, Children::Loaded(_)) {
                let (generation, path) = (n.generation, n.path.clone());
                self.tree.get_mut(id).count_asked = true;
                self.counter.request(id, generation, path);
            }
        }
    }

    /// 計算中なら、数えたファイルの数。
    pub fn sizing_count(&self) -> Option<u64> {
        self.sizing.as_ref().map(|_| self.sizer.scanned())
    }

    /// メモリ・CPU を測り直す。表示が変わったら true。
    pub fn usage_tick(&mut self) -> bool {
        if self.search.is_none() && self.grep.is_none() && self.trim_at.is_some_and(|t| Instant::now() >= t) {
            // 返す処理は少し時間がかかることがあるので、画面のスレッドでは行わない。
            std::thread::spawn(sysinfo::release_memory);
            self.trims_left = self.trims_left.saturating_sub(1);
            self.trim_at = (self.trims_left > 0).then(|| Instant::now() + Duration::from_millis(1500));
        }
        // メインのストレージの使用量は名前の帯に出すので、show_usage が切れていても測る。
        let disk_before = self.usage.disk;
        let changed = self.usage.tick();
        let mut redraw = (changed && self.show_usage) || self.usage.disk != disk_before;
        // 全てのストレージの使用量は、キーの一覧を出している間だけ、2 秒ごとに裏で測る
        // （応えないディスクがあっても画面を止めないように）。
        if let Some(rx) = &self.disks_rx {
            match rx.try_recv() {
                Ok(d) => {
                    self.disks_rx = None;
                    if d != self.disks {
                        self.disks = d;
                        redraw = true;
                    }
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.disks_rx = None,
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        } else if self.show_keys && Instant::now() >= self.disks_due {
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.send(crate::storage::disks());
            });
            self.disks_rx = Some(rx);
            self.disks_due = Instant::now() + Duration::from_secs(2);
        }
        redraw
    }

    // ── 詳しい情報（i）─────────────────────────────

    fn open_info(&mut self) {
        let Some(id) = self.selected() else { return };
        let n = self.tree.get(id);
        let path = n.path.clone();
        let lmeta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => return self.flash(format!("読み込めません: {e}")),
        };
        use std::os::unix::fs::MetadataExt;
        let home = self.home.to_string_lossy().into_owned();
        let mut rows = Vec::new();
        let mut add = |t: &str, d: String| rows.push(ListRow { title: t.into(), detail: d });
        let when = |t: std::io::Result<std::time::SystemTime>| match t {
            Ok(t) => chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M:%S").to_string(),
            Err(_) => "—".into(),
        };
        add("名前", n.name.clone());
        let parent = path.parent().map(|p| pretty(&p.to_string_lossy(), &home)).unwrap_or_default();
        add("場所", parent);
        // リンクは、行き先の情報を出す（行き先がなければリンク自身）。
        let target = lmeta.is_symlink().then(|| std::fs::metadata(&path).ok()).flatten();
        let meta = target.clone().unwrap_or_else(|| lmeta.clone());
        let mut kind = sysinfo::file_type_name(lmeta.mode()).to_string();
        if meta.is_file() && meta.mode() & 0o111 != 0 && !lmeta.is_symlink() {
            kind = "実行ファイル".into();
        }
        add("種類", kind);
        if lmeta.is_symlink() {
            let to = std::fs::read_link(&path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            match &target {
                Some(t) => add("リンク先", format!("{to}（{}）", sysinfo::file_type_name(t.mode()))),
                None => add("リンク先", format!("{to}（見つかりません）")),
            }
        }
        if meta.is_dir() {
            if let Children::Loaded(k) = &n.children {
                add("中の項目", format!("{} 件", k.len()));
            }
            match n.deep_size {
                Some(d) => add("合計サイズ", format!("{}（{} バイト）", crate::ui::human_size(d), with_commas(d))),
                None => add("合計サイズ", "未計算（z）".into()),
            }
        } else {
            add("大きさ", format!("{}（{} バイト）", crate::ui::human_size(meta.len()), with_commas(meta.len())));
        }
        add("権限", format!("{}（{:o}）", sysinfo::perm_string(meta.mode()), meta.mode() & 0o7777));
        add("所有者", sysinfo::user_name(meta.uid()));
        add("グループ", sysinfo::group_name(meta.gid()));
        add("更新", when(meta.modified()));
        add("アクセス", when(meta.accessed()));
        add("作成", when(meta.created()));
        if meta.nlink() > 1 && !meta.is_dir() {
            add("ハードリンク", format!("{} 個", meta.nlink()));
        }
        self.list = Some(ListView { kind: ListKind::Info, rows, selected: 0, offset: 0, picked: HashSet::new() });
    }

    // ── root 権限で開く（R）───────────────────────────

    fn admin_here(&mut self) {
        if self.admin {
            return self.flash("root 権限で動いています");
        }
        let Some(id) = self.selected_dir() else { return };
        let path = self.tree.get(id).path.clone();
        self.ask_admin(path);
    }

    /// root 権限で開く前に、必ず注意を添えて確かめる。
    fn ask_admin(&mut self, path: PathBuf) {
        self.confirm = Some(Confirm {
            title: "root 権限で開く",
            detail: format!("{}（sudo）", pretty(&path.to_string_lossy(), &self.home.to_string_lossy())),
            action: ConfirmAction::Admin(path),
            danger: true,
            note: Some("⚠ 読み取りのみ。q で終了"),
        });
    }

    /// 権限がなくて読めなかったフォルダなら、root 権限で開くかを聞く。聞いたら true。
    fn offer_admin(&mut self, id: NodeId) -> bool {
        if self.admin || !matches!(&self.tree.get(id).children, Children::Error(m) if m == NO_PERMISSION) {
            return false;
        }
        let path = self.tree.get(id).path.clone();
        self.ask_admin(path);
        true
    }

    /// root 権限の kozues から戻ったら、開いているところを読み直す。
    pub fn after_admin(&mut self, ok: bool) {
        self.reload_all();
        self.flash(if ok { "root 権限から戻りました" } else { "root 権限で開けませんでした" });
    }

    // ── 分割ビュー（上下）───────────────────────────

    /// 操作中の区画と控えの区画を入れ替える（中身を丸ごと交換する）。
    pub fn swap_pane(&mut self) {
        let Some(o) = self.other.as_mut() else { return };
        let t = o.tree.take().expect("控えの区画にツリーがない");
        o.tree = Some(std::mem::replace(&mut self.tree, t));
        std::mem::swap(&mut o.rows, &mut self.rows);
        std::mem::swap(&mut o.cursor, &mut self.cursor);
        std::mem::swap(&mut o.offset, &mut self.offset);
        std::mem::swap(&mut o.view_height, &mut self.view_height);
        std::mem::swap(&mut o.filter, &mut self.filter);
        std::mem::swap(&mut o.pending_reveal, &mut self.pending_reveal);
        std::mem::swap(&mut o.pending_select, &mut self.pending_select);
        std::mem::swap(&mut o.pending_enter, &mut self.pending_enter);
        std::mem::swap(&mut o.last_cursor_y, &mut self.last_cursor_y);
        std::mem::swap(&mut o.last_anchor, &mut self.last_anchor);
        std::mem::swap(&mut o.shift, &mut self.shift);
        std::mem::swap(&mut o.shift_target, &mut self.shift_target);
        std::mem::swap(&mut o.keep_y, &mut self.keep_y);
    }

    /// `_`：上下に分ける。分けていれば、控えの区画を閉じる。
    fn toggle_split(&mut self) {
        if self.other.is_some() {
            self.other = None;
            self.active_top = true;
            self.watch_dirty = true;
            return self.flash("分割を閉じました");
        }
        // 下の区画を、今と同じ場所で作る。
        let snap = self.snapshot();
        self.other = Some(PaneState { tree: Some(Tree::new(&snap.root)), view_height: self.view_height, ..Default::default() });
        self.swap_pane();
        self.load_tab(snap);
        self.swap_pane();
        self.watch_dirty = true;
        self.flash("上下に分割しました（% で切り替え）");
    }

    /// `%`：操作する区画を切り替える。
    fn switch_pane(&mut self) {
        if self.other.is_none() {
            return;
        }
        self.filter = None;
        self.swap_pane();
        self.active_top = !self.active_top;
        self.asked_preview = None;
    }

    /// 控えの区画の、開いているフォルダ（自動更新用）。
    fn other_dirs(&self) -> Vec<PathBuf> {
        let Some(t) = self.other.as_ref().and_then(|o| o.tree.as_ref()) else { return Vec::new() };
        t.expanded_under(t.root)
            .into_iter()
            .filter(|&id| matches!(t.get(id).children, Children::Loaded(_)))
            .map(|id| t.get(id).path.clone())
            .collect()
    }
}

/// 入力欄の文字を編集する。変わったら true。
fn edit_text(s: &mut String, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('u') if ctrl => {
            let changed = !s.is_empty();
            s.clear();
            changed
        }
        KeyCode::Char(c) if !ctrl => {
            s.push(c);
            true
        }
        KeyCode::Backspace => s.pop().is_some(),
        _ => false,
    }
}

/// ファイルを変える操作か（root 権限のときは使えない）。
pub fn edits(a: Action) -> bool {
    matches!(
        a,
        Action::Copy
            | Action::Cut
            | Action::Paste
            | Action::Rename
            | Action::NewFile
            | Action::NewDir
            | Action::Trash
            | Action::Undo
            | Action::OpenTrash
            | Action::Shell
            | Action::AddBookmark
            | Action::PasteLink
            | Action::Compress
            | Action::Extract
    )
}

/// 3 桁ごとにカンマを入れる（1234567 → 1,234,567）。
pub fn with_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commas() {
        assert_eq!(with_commas(0), "0");
        assert_eq!(with_commas(999), "999");
        assert_eq!(with_commas(1000), "1,000");
        assert_eq!(with_commas(1234567), "1,234,567");
    }
}
