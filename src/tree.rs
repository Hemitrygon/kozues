//! ツリーの中身（ノードの置き場と、画面に並べる行の作成）。
//!
//! ノードは `Vec<Node>` に置き、番号（`NodeId`）で指し合う。
//! 使わなくなった番号は `free` に戻して使い回す。使い回した番号に
//! 古い読み込み結果が届かないよう、ノードごとに `generation` を持つ。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::loader::Entry;
use crate::sort::SortSpec;

pub type NodeId = usize;

/// 下の階層の合計の大きさ（z・Z）の表。パスそのものでなく、パスのハッシュ（64 ビット）を鍵にする。
/// 大きなフォルダでは数万件になり、パスを丸ごと持つと数 MB になるため。
#[derive(Default, Debug)]
pub struct DeepSizes(HashMap<u64, u64>);

impl DeepSizes {
    fn key(path: &Path) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        h.finish()
    }

    pub fn get(&self, path: &Path) -> Option<u64> {
        // z を使っていないときは、ハッシュを計算しない（読み込みのたびに全ての項目で呼ばれるため）。
        if self.0.is_empty() {
            return None;
        }
        self.0.get(&Self::key(path)).copied()
    }

    pub fn insert(&mut self, path: &Path, size: u64) {
        self.0.insert(Self::key(path), size);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
        self.0.shrink_to_fit();
    }

    pub fn extend(&mut self, other: DeepSizes) {
        self.0.extend(other.0);
    }
}

static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    /// シンボリックリンク。`to_dir` はリンク先がディレクトリかどうか。
    Symlink { to_dir: bool },
    Other,
}

#[derive(Debug)]
pub enum Children {
    NotLoaded,
    Loading,
    Loaded(Vec<NodeId>),
    Error(String),
}

#[derive(Debug)]
pub struct Node {
    pub name: String,
    pub path: PathBuf,
    pub parent: Option<NodeId>,
    pub kind: Kind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    pub exec: bool,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// 下の全ての階層を足した大きさ（z で計算したフォルダだけ）。
    pub deep_size: Option<u64>,
    /// 読み込む前に数えた、中の項目の数（`Some(None)` は読めなかった）。
    pub count: Option<Option<usize>>,
    /// 数えるよう頼んだか（同じフォルダを何度も頼まない）。
    pub count_asked: bool,
    pub children: Children,
    pub expanded: bool,
    pub generation: u64,
    /// 最後に頼んだ読み込みの番号（古い読み込みが後から届いても、取り込まないため）。
    pub listing_seq: u64,
}

impl Node {
    /// 深さ `c` の祖先が最後の子か（罫線を描くとき）。
    pub fn guide_last(guides: u128, c: usize) -> bool {
        c < 128 && guides >> c & 1 == 1
    }
    /// 中に入れる（開ける）ノードか。
    pub fn is_dir_like(&self) -> bool {
        matches!(self.kind, Kind::Dir | Kind::Symlink { to_dir: true })
    }
}

/// 画面に並べる 1 行。
#[derive(Debug, Clone)]
pub struct Row {
    pub kind: RowKind,
    pub depth: usize,
    /// 罫線の部品。深さ c の祖先が最後の子なら c ビット目が 1（行ごとに Vec を持たないよう、ビットにまとめる）。
    /// 128 階層より深い所は「最後でない」として描く。
    pub guides: u128,
    /// この行が兄弟の中で最後か。
    pub is_last: bool,
}

#[derive(Debug, Clone)]
pub enum RowKind {
    Node(NodeId),
    /// 開いたが、まだ読み込み中。
    Loading(NodeId),
    /// 読めなかった。
    Error(NodeId),
    /// 開いたが空。
    Empty(NodeId),
}

impl RowKind {
    pub fn node(&self) -> NodeId {
        match *self {
            RowKind::Node(id) | RowKind::Loading(id) | RowKind::Error(id) | RowKind::Empty(id) => {
                id
            }
        }
    }
}

pub struct Tree {
    pub nodes: Vec<Node>,
    free: Vec<NodeId>,
    next_generation: u64,
    pub root: NodeId,
}

impl Tree {
    pub fn new(root_path: &Path) -> Self {
        let mut tree = Tree {
            nodes: Vec::new(),
            free: Vec::new(),
            next_generation: 1,
            root: 0,
        };
        let root = tree.alloc(node_for_path(root_path, None));
        tree.nodes[root].expanded = true;
        tree.root = root;
        tree
    }

    fn alloc(&mut self, mut node: Node) -> NodeId {
        // 世代は全てのツリーで通し番号にする（分割ビューで、2 つのツリーの読み込み結果を見分けるため）。
        node.generation = NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.next_generation = node.generation + 1;
        if let Some(id) = self.free.pop() {
            self.nodes[id] = node;
            id
        } else {
            self.nodes.push(node);
            self.nodes.len() - 1
        }
    }

    /// `id` から下をすべて捨てる（`id` 自身も）。
    fn free_subtree(&mut self, id: NodeId) {
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            if let Children::Loaded(kids) =
                std::mem::replace(&mut self.nodes[n].children, Children::NotLoaded)
            {
                stack.extend(kids);
            }
            // 古い読み込み結果が当たらないよう、世代を変えておく。名前とパスは使い回すまで要らないので放す。
            self.nodes[n].generation = 0;
            self.nodes[n].name = String::new();
            self.nodes[n].path = PathBuf::new();
            self.free.push(n);
        }
    }

    /// 読み込みを頼む前に、新しい番号を振る（届いた結果のうち、最後に頼んだ物だけを取り込む）。
    pub fn begin_listing(&mut self, id: NodeId) -> u64 {
        let seq = NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.nodes[id].listing_seq = seq;
        seq
    }

    /// この読み込み結果が、このツリーのものか。
    pub fn owns(&self, id: NodeId, generation: u64) -> bool {
        id < self.nodes.len() && self.nodes[id].generation == generation
    }

    pub fn get(&self, id: NodeId) -> &Node {
        &self.nodes[id]
    }

    pub fn get_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id]
    }

    /// 読み込み結果を受け取る。もとからある子は（名前が同じなら）使い回し、
    /// 開いている状態や孫を保つ。`generation` が合わなければ捨てる。
    pub fn apply_listing(
        &mut self,
        id: NodeId,
        generation: u64,
        seq: u64,
        result: Result<Vec<Entry>, String>,
        sort: &SortSpec,
        sizes: &DeepSizes,
    ) -> bool {
        // 世代が違う（捨てた番号）・後から頼んだ読み込みがある・もうフォルダでない、なら捨てる。
        if id >= self.nodes.len()
            || self.nodes[id].generation != generation
            || self.nodes[id].listing_seq != seq
            || !self.nodes[id].is_dir_like()
        {
            return false;
        }
        let entries = match result {
            Ok(e) => e,
            Err(msg) => {
                if let Children::Loaded(old) =
                    std::mem::replace(&mut self.nodes[id].children, Children::NotLoaded)
                {
                    for k in old {
                        self.free_subtree(k);
                    }
                }
                self.nodes[id].children = Children::Error(msg);
                return true;
            }
        };

        let old = match std::mem::replace(&mut self.nodes[id].children, Children::Loading) {
            Children::Loaded(v) => v,
            _ => Vec::new(),
        };
        // 名前は写さずに取り出して鍵にする（使い回すときに戻す）。
        let mut by_name: HashMap<String, NodeId> = HashMap::with_capacity(old.len());
        for k in old {
            by_name.insert(std::mem::take(&mut self.nodes[k].name), k);
        }

        let mut kids = Vec::with_capacity(entries.len());
        for e in entries {
            if let Some(k) = by_name.remove(&e.name) {
                let was_dir = self.nodes[k].is_dir_like();
                let n = &mut self.nodes[k];
                n.name = e.name;
                n.kind = e.kind;
                n.size = e.size;
                n.modified = e.modified;
                n.hidden = e.hidden;
                n.exec = e.exec;
                n.mode = e.mode;
                n.uid = e.uid;
                n.gid = e.gid;
                if let Some(d) = sizes.get(&e.path) {
                    n.deep_size = Some(d);
                }
                n.path = e.path;
                if was_dir && !n.is_dir_like() {
                    // ディレクトリでなくなった。
                    n.expanded = false;
                    let gone = std::mem::replace(&mut n.children, Children::NotLoaded);
                    if let Children::Loaded(gone) = gone {
                        for g in gone {
                            self.free_subtree(g);
                        }
                    }
                }
                kids.push(k);
            } else {
                let deep_size = sizes.get(&e.path);
                let node = Node {
                    name: e.name,
                    path: e.path,
                    parent: Some(id),
                    kind: e.kind,
                    size: e.size,
                    modified: e.modified,
                    hidden: e.hidden,
                    exec: e.exec,
                    mode: e.mode,
                    uid: e.uid,
                    gid: e.gid,
                    deep_size,
                    count: None,
                    count_asked: false,
                    children: Children::NotLoaded,
                    expanded: false,
                    generation: 0,
                    listing_seq: 0,
                };
                kids.push(self.alloc(node));
            }
        }
        for (name, gone) in by_name {
            // 消えた子は名前を戻してから捨てる（free_subtree が名前を放す）。
            self.nodes[gone].name = name;
            self.free_subtree(gone);
        }
        sort.sort_ids(&mut kids, &self.nodes);
        self.nodes[id].children = Children::Loaded(kids);
        true
    }

    /// 読み込み済みの子をすべて並べ直す。
    pub fn resort(&mut self, sort: &SortSpec) {
        for i in 0..self.nodes.len() {
            if let Children::Loaded(kids) = &mut self.nodes[i].children {
                let mut kids = std::mem::take(kids);
                sort.sort_ids(&mut kids, &self.nodes);
                self.nodes[i].children = Children::Loaded(kids);
            }
        }
    }

    /// 計算した合計の大きさを、ツリーの中のフォルダに入れる。何か変わったら true。
    pub fn set_deep_sizes(&mut self, sizes: &DeepSizes) -> bool {
        let mut changed = false;
        for n in &mut self.nodes {
            if n.generation != 0
                && n.is_dir_like()
                && let Some(d) = sizes.get(&n.path)
                && n.deep_size != Some(d)
            {
                n.deep_size = Some(d);
                changed = true;
            }
        }
        changed
    }

    /// 数えた項目の数を入れる（このツリーのノードでなければ何もしない）。変わったら true。
    pub fn set_count(&mut self, id: NodeId, generation: u64, c: Option<usize>) -> bool {
        if !self.owns(id, generation) || self.nodes[id].count == Some(c) {
            return false;
        }
        self.nodes[id].count = Some(c);
        true
    }

    /// 項目の数を数え直せるようにする（再読み込みのとき）。
    pub fn forget_counts(&mut self) {
        for n in &mut self.nodes {
            n.count_asked = false;
        }
    }

    /// 根を一つ上へ。親のノードがまだなければ作る（作ったら、読み込みが要る）。
    /// 戻り値は「読み込みが要るノード」。
    pub fn root_up(&mut self) -> Option<NodeId> {
        let root = self.root;
        if let Some(p) = self.nodes[root].parent {
            self.root = p;
            self.nodes[p].expanded = true;
            return None;
        }
        let parent_path = self.nodes[root].path.parent()?.to_path_buf();
        let mut parent = node_for_path(&parent_path, None);
        parent.expanded = true;
        // 今の根を、親の唯一の子として仮に入れておく。読み込みが届いたら
        // 名前で照らし合わせて使い回すので、今の根の中身はそのまま残る。
        parent.children = Children::Loaded(vec![root]);
        let p = self.alloc(parent);
        self.nodes[root].parent = Some(p);
        self.root = p;
        Some(p)
    }

    /// 選んだノードを根にする（祖先は残すので `root_up` ですぐ戻れる）。
    pub fn set_root(&mut self, id: NodeId) {
        self.root = id;
        self.nodes[id].expanded = true;
    }

    /// 全部を捨てて、別の場所を根にする。
    pub fn reset(&mut self, root_path: &Path) {
        *self = Tree::new(root_path);
    }

    /// `id` の下にあるフォルダを、すべて畳む（`id` 自身は変えない）。
    pub fn collapse_descendants(&mut self, id: NodeId) {
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            if let Children::Loaded(kids) = &self.nodes[n].children {
                stack.extend(kids.iter().copied());
            }
            if n != id {
                self.nodes[n].expanded = false;
            }
        }
    }

    pub fn collapse_all(&mut self) {
        for n in &mut self.nodes {
            n.expanded = false;
        }
        let root = self.root;
        self.nodes[root].expanded = true;
    }

    /// 開いていないフォルダが読んだ中身を放す（先読みの分も、たたんだ分も）。放したノードの数を返す。
    /// `keep` に入っているフォルダと、下に開いたままのフォルダがあるフォルダ（開き具合を残すため）は放さない。
    /// 開いていないフォルダの子は行にならないので、放しても画面は変わらない。
    pub fn unload_closed(&mut self, keep: &HashSet<NodeId>) -> usize {
        let mut drop = Vec::new();
        for id in self.expanded_under(self.root) {
            let Children::Loaded(kids) = &self.nodes[id].children else { continue };
            for &k in kids {
                let n = &self.nodes[k];
                if !n.expanded
                    && matches!(n.children, Children::Loaded(_))
                    && !keep.contains(&k)
                    && !self.has_expanded_below(k)
                {
                    drop.push(k);
                }
            }
        }
        let before = self.free.len();
        for &k in &drop {
            if let Children::Loaded(kids) = std::mem::replace(&mut self.nodes[k].children, Children::NotLoaded) {
                for g in kids {
                    self.free_subtree(g);
                }
            }
            // 前に数えた項目の数は古いかもしれないので、次に見えたときに数え直す。
            let n = &mut self.nodes[k];
            n.count = None;
            n.count_asked = false;
        }
        self.free.len() - before
    }

    /// `id` の下に、開いたフォルダがあるか（`id` 自身は見ない）。
    fn has_expanded_below(&self, id: NodeId) -> bool {
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            if let Children::Loaded(kids) = &self.nodes[n].children {
                for &k in kids {
                    if self.nodes[k].expanded {
                        return true;
                    }
                    // 読み込んだフォルダだけをたどる（ファイルは積まない）。
                    if matches!(self.nodes[k].children, Children::Loaded(_)) {
                        stack.push(k);
                    }
                }
            }
        }
        false
    }

    /// `id` と、その下で開いているディレクトリの一覧（読み直しに使う）。
    pub fn expanded_under(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            out.push(n);
            if let Children::Loaded(kids) = &self.nodes[n].children {
                for &k in kids {
                    if self.nodes[k].expanded {
                        stack.push(k);
                    }
                }
            }
        }
        out
    }

    /// 画面に並べる行を作る。
    /// `filter` を渡すと、そのフォルダの子は、集合に入っているものだけを並べる（絞り込み）。
    pub fn flatten(&self, show_hidden: bool, filter: Option<(NodeId, &HashSet<NodeId>)>) -> Vec<Row> {
        let mut rows = Vec::new();
        rows.push(Row {
            kind: RowKind::Node(self.root),
            depth: 0,
            guides: 0,
            is_last: true,
        });
        self.flatten_children(self.root, 1, 0, show_hidden, filter, &mut rows);
        rows
    }

    fn flatten_children(
        &self,
        id: NodeId,
        depth: usize,
        guides: u128,
        show_hidden: bool,
        filter: Option<(NodeId, &HashSet<NodeId>)>,
        rows: &mut Vec<Row>,
    ) {
        let node = &self.nodes[id];
        if !node.expanded {
            return;
        }
        match &node.children {
            Children::NotLoaded | Children::Loading => rows.push(Row {
                kind: RowKind::Loading(id),
                depth,
                guides,
                is_last: true,
            }),
            Children::Error(_) => rows.push(Row {
                kind: RowKind::Error(id),
                depth,
                guides,
                is_last: true,
            }),
            Children::Loaded(kids) => {
                let visible: Vec<NodeId> = kids
                    .iter()
                    .copied()
                    .filter(|&k| show_hidden || !self.nodes[k].hidden)
                    .filter(|k| match filter {
                        Some((parent, keep)) if parent == id => keep.contains(k),
                        _ => true,
                    })
                    .collect();
                if visible.is_empty() {
                    rows.push(Row {
                        kind: RowKind::Empty(id),
                        depth,
                        guides,
                        is_last: true,
                    });
                    return;
                }
                let last = visible.len() - 1;
                for (i, k) in visible.into_iter().enumerate() {
                    let is_last = i == last;
                    rows.push(Row {
                        kind: RowKind::Node(k),
                        depth,
                        guides,
                        is_last,
                    });
                    // この子の下の行には、深さ depth - 1 の祖先（この子）が最後かを足す。
                    let c = depth - 1;
                    let next = if is_last && c < 128 { guides | 1u128 << c } else { guides };
                    self.flatten_children(k, depth + 1, next, show_hidden, filter, rows);
                }
            }
        }
    }
}

/// パスから（読み込み前の）ノードを作る。根や、根の親に使う。
fn node_for_path(path: &Path, parent: Option<NodeId>) -> Node {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let e = crate::loader::entry_for(path, name);
    Node {
        name: e.name,
        path: e.path,
        parent,
        kind: e.kind,
        size: e.size,
        modified: e.modified,
        hidden: e.hidden,
        exec: e.exec,
        mode: e.mode,
        uid: e.uid,
        gid: e.gid,
        deep_size: None,
        count: None,
        count_asked: false,
        children: Children::NotLoaded,
        expanded: false,
        generation: 0,
        listing_seq: 0,
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::time::Instant;

    /// 大きなフォルダでの時間を測る（`KOZUES_BENCH=フォルダ cargo test --release bench -- --ignored --nocapture`）。
    #[test]
    #[ignore]
    fn big_dir() {
        let Ok(dir) = std::env::var("KOZUES_BENCH") else { return };
        let dir = PathBuf::from(dir);
        let t = Instant::now();
        let entries: Vec<Entry> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| crate::loader::entry_for(&e.path(), e.file_name().to_string_lossy().into_owned()))
            .collect();
        eprintln!("読み込み {} 件: {:?}", entries.len(), t.elapsed());
        let mut tree = Tree::new(&dir);
        let root = tree.root;
        let generation = tree.get(root).generation;
        let seq = tree.begin_listing(root);
        let t = Instant::now();
        tree.apply_listing(root, generation, seq, Ok(entries), &SortSpec::default(), &DeepSizes::default());
        eprintln!("取り込みと並べ替え: {:?}", t.elapsed());
        let t = Instant::now();
        let rows = tree.flatten(false, None);
        eprintln!("行の作成 {} 行: {:?}", rows.len(), t.elapsed());
    }

    #[test]
    fn deep_sizes_by_path() {
        let mut d = DeepSizes::default();
        d.insert(Path::new("/a/b"), 10);
        d.insert(Path::new("/a/c"), 20);
        assert_eq!(d.get(Path::new("/a/b")), Some(10));
        assert_eq!(d.get(Path::new("/a/c")), Some(20));
        assert_eq!(d.get(Path::new("/a")), None);
        // 同じパスなら書き方が違っても同じ（Path の比べ方と同じ）。
        assert_eq!(d.get(Path::new("/a//b/")), Some(10));
        d.clear();
        assert!(d.is_empty());
    }

    /// 本物のフォルダを読んで、ツリーに入れる（試験用）。
    fn load(tree: &mut Tree, id: NodeId) {
        let dir = tree.get(id).path.clone();
        let entries: Vec<Entry> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| crate::loader::entry_for(&e.path(), e.file_name().to_string_lossy().into_owned()))
            .collect();
        let generation = tree.get(id).generation;
        let seq = tree.begin_listing(id);
        tree.apply_listing(id, generation, seq, Ok(entries), &SortSpec::default(), &DeepSizes::default());
    }

    fn child(tree: &Tree, id: NodeId, name: &str) -> NodeId {
        match &tree.get(id).children {
            Children::Loaded(k) => *k.iter().find(|&&k| tree.get(k).name == name).unwrap(),
            _ => panic!("not loaded"),
        }
    }

    #[test]
    fn unload_closed_folders() {
        let d = std::env::temp_dir().join(format!("kozues-tree-test-{}", std::process::id()));
        for sub in ["a/a1", "b/b1/b2", "c", "e/e1"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        std::fs::write(d.join("c/f"), "").unwrap();
        let mut t = Tree::new(&d);
        let root = t.root;
        load(&mut t, root);
        let (a, b, c, e) = (child(&t, root, "a"), child(&t, root, "b"), child(&t, root, "c"), child(&t, root, "e"));
        // a は先読みしただけ。b はたたんだが、中の b1 は開いたまま。c は先読みで、keep に入れる。e は開いている。
        load(&mut t, a);
        load(&mut t, b);
        let b1 = child(&t, b, "b1");
        load(&mut t, b1);
        t.get_mut(b1).expanded = true;
        load(&mut t, c);
        load(&mut t, e);
        t.get_mut(e).expanded = true;
        let e1 = child(&t, e, "e1");
        load(&mut t, e1);
        let rows_before = t.flatten(false, None).len();

        let keep: HashSet<NodeId> = [c].into_iter().collect();
        t.get_mut(a).count = Some(Some(1));
        t.get_mut(a).count_asked = true;
        assert_eq!(t.unload_closed(&keep), 1, "放したノードは a の中の a1 だけ（e1 は空）");
        assert_eq!(t.get(a).count, None, "前に数えた数は捨てる");
        assert!(!t.get(a).count_asked);
        assert!(matches!(t.get(a).children, Children::NotLoaded));
        assert!(matches!(t.get(e1).children, Children::NotLoaded));
        assert!(matches!(t.get(b).children, Children::Loaded(_)), "下に開いたフォルダがあるので残す");
        assert!(matches!(t.get(c).children, Children::Loaded(_)), "keep に入っている");
        assert!(matches!(t.get(e).children, Children::Loaded(_)), "開いている");
        assert_eq!(t.flatten(false, None).len(), rows_before, "画面の行は変わらない");
        // 放した番号は使い回される。読み直しもできる。
        load(&mut t, a);
        assert!(matches!(t.get(a).children, Children::Loaded(ref k) if k.len() == 1));
        std::fs::remove_dir_all(&d).ok();
    }
}
