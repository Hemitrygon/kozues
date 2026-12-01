# kozues

[![version](https://img.shields.io/badge/version-0.1.0-blue)](Cargo.toml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-green)](#ライセンス)
[![Rust](https://img.shields.io/badge/Rust-2024%20edition-orange?logo=rust)](https://www.rust-lang.org/)
[![platform](https://img.shields.io/badge/platform-Linux-lightgrey?logo=linux&logoColor=white)](#動く環境)
[![ratatui](https://img.shields.io/badge/TUI-ratatui-7aa2f7)](https://ratatui.rs/)

rust製の、端末の中で動くTUIファイルマネージャーです。ツリーでフォルダ、ファイルが表示されます。

<img src="readme/thumbnail.gif" width="800" alt="フォルダの移動、プレビュー、ファイルの選択と移動、検索の動き">

- フォルダを開くと、その場に下の階層が現れます（画面は切り替わりません）。
- 読み込みは裏で先回りしておくので、開くときに待たされません。
- 絞り込み・下の階層までの検索・プレビュー・コピーや移動・ゴミ箱・タブ・上下の分割などが使えます。
- その場所ですぐシェルを開き、exitでツリーに戻れます。
- 下の全ての階層を足した大きさを計算して並べられます。
- 権限がなくて開けないフォルダは、root 権限（sudo）で見られます。
- USB メモリなどの外部ストレージを、マウントして開けます。
- SMB・SFTP などのネットワークの場所に接続できます（KDE の kio-fuse を使います）。

<img src="readme/preview.webp" width="800" alt="ツリーと右側のプレビュー">

## 動く環境

- Linux（`/proc`、`xdg-open`、freedesktop のゴミ箱を使います）
- 24 ビットカラー（truecolor）に対応した端末
- 外部ストレージのマウントに `udisksctl`（udisks2）、デバイスの一覧に `lsblk` を使います。
- ネットワークの接続に KDE の `kio-fuse` と systemd の `busctl`、サーバー探しに `avahi-browse`（なくても動きます）を使います。
- アイコンを出すには [Nerd Font](https://www.nerdfonts.com/) が必要です。ない場合は `--plain` で起動してください。

### フォント

アイコンを出すには、Nerd Font をどれか 1 つ入れて、ターミナルのフォントに選びます。

- [Nerd Fonts のダウンロードページ](https://www.nerdfonts.com/font-downloads)（例：Hack Nerd Font）
- 日本語の文字の間が空いて見えるときは、日本語に対応した [HackGen](https://github.com/yuru7/HackGen/releases) の **HackGen Console NF** がおすすめです（`HackGen_NF_vX.X.X.zip` の中にあります）。

フォントは `~/.local/share/fonts/` の下に置き、`fc-cache -f` を実行してから、ターミナルの設定でそのフォントを選びます。

## インストール

> 必要な物のそろえ方から、シェルとの連携・root 権限で開くための設定までの詳しい手順は、[インストールと設定（詳しい手順）](docs/install.md) にあります。

Rust のツールチェーン（`cargo`、1.91 以上）が必要です。まだなら [rustup](https://rustup.rs/) で入れてください。

```sh
git clone https://github.com/Hemitrygon/kozues.git
cd kozues
cargo install --path .
```

`~/.cargo/bin/kozues` に入ります（`~/.cargo/bin` が `PATH` に入っていることを確かめてください）。
コードを更新したときは、もう一度 `cargo install --path .` を実行します。

インストールせずに試すときは、次のようにします。

```sh
cargo run --release -- [場所]
```

### シェルとの連携

`~/.zshrc` に次の 1 行を書き、シェルを開き直すと、`kz` で起動できるようになります。
`q` で終了すると、シェルも、そのときカーソルがあったフォルダ（ファイルの上なら、それが入っているフォルダ）へ `cd` します。

```sh
eval "$(kozues --init zsh)"
```

bash なら `~/.bashrc` に、`zsh` を `bash` に変えて書きます。

```sh
eval "$(kozues --init bash)"
```

詳しい手順は、[シェルとの連携](docs/install.md#シェルとの連携) にあります。

## 使い方

```sh
kozues [オプション] [場所]
```

| オプション | 意味 |
| --- | --- |
| `場所` | 最初に開く場所（省略すると今いる場所） |
| `-a`, `--hidden` | 隠しファイルも出す |
| `-p`, `--preview` | プレビューを出して起動する |
| `--plain` | アイコンを使わない（環境変数 `KOZUES_ICONS=plain` でも可） |
| `--nerd` | Nerd Font のアイコンを使う（既定） |
| `--cd-file FILE` | `q` で終了したときにカーソルがあったフォルダのパスを FILE に書き出す（`kz` が使う。ふつうは指定しなくてよい） |
| `--init zsh\|bash` | シェルの関数 `kz` を出す。`kz` で起動すると、`q` で終了したとき、ターミナルもそのフォルダへ移る（上の「シェルとの連携」） |
| `--sample-config` | 設定ファイルの例を出す。`~/.config/kozues/config.toml` に保存すると、次の起動から読み込む |
| `--config-dir DIR` | 設定ファイル（`config.toml`）とブックマーク（`bookmarks.txt`）を、`~/.config/kozues` の代わりに DIR から読み書きする |
| `-h`, `--help` | 使い方を出す |
| `-V`, `--version` | バージョンを出す |

起動したら `?` で、画面の下のキーの一覧（分類ごとの表）を出し入れできます。閉じているときは、右下の隅に `? ヘルプ` と出ます。

<img src="readme/keys.webp" width="800" alt="画面の下のキーの一覧">

## キー操作

上下の移動は、今いるフォルダの中を巡回します。上の階層へは `Esc` で出ます。

| キー | 動き |
| --- | --- |
| `t` / `↑`・`d` / `↓` | 上・下 |
| `Enter` | フォルダに入る。ファイルは開くアプリを選ぶ（既定のアプリ・端末のエディタ・VS Code・その種類のファイルを開けるアプリ） |
| `Esc` | 親へ戻る |
| `/` | フォルダの中を名前で絞り込む |
| `F` | 下の階層まで探す |
| `p` | 右側のプレビューの出し入れ |
| `[` / `]` | プレビューを上へ・下へ（半ページ） |
| `Space` | 中に入らずに開く・閉じる |
| `T` | その場所でシェルを開く（`exit` で戻る） |
| `.` | 選んだフォルダをツリーの一番上に固定 |
| `BS`（`,`） | 固定を一つ上へ |
| `~` | ホームを固定 |
| `c` | 全て閉じる |
| `e` | 外部ストレージを開く（1 つならすぐ移る。マウントしていなければ、確かめてからマウント） |
| `E` | デバイス一覧（マウントしている場所。Enter で移る・マウントする） |
| `N` | ネットワーク（保存した接続先・マウントしている物・見つかったサーバー） |
| `h` | 隠しファイルの表示の切り替え |
| `s` / `S` | ソート（名前・サイズ・更新日時・種類〔拡張子〕）・逆順 |
| `z` / `Z` | 再帰的にサイズを計算して、大きい順・小さい順に並べる（`s`・`S` で普通の並べ方に戻る） |
| `f` | フォルダを先に並べるかの切り替え |
| `r` | 再読み込み |
| `i` | 詳しい情報（権限・所有者・リンク先・日時など） |
| `R` | root 権限（sudo）で開く（読み取りのみ。確認あり） |
| `PgUp` / `PgDn` | 半ページ上へ・下へ |
| `Home` / `End` | 先頭・末尾 |
| `m` / `M` | 選択・選択を全て解除 |
| `y` / `x` / `v` | コピー・切り取り・貼り付け |
| `X` | 切り取りを全て解除 |
| `n` | 名前の変更 |
| `a` / `A` | 新しいファイル・新しいフォルダ |
| `D` / `Delete` | ゴミ箱へ（確認あり） |
| `U` | 元に戻す（確認あり） |
| `G` | ゴミ箱の中身（戻す・完全に削除） |
| `b` / `B` | ブックマーク・ブックマークに追加 |
| `o` / `w` | 新しいタブ・タブを閉じる |
| `Tab` / `Shift+Tab`・`1`〜`9` | タブの切り替え |
| `_` / `%` | 上下に分割・操作する区画の切り替え |
| `?` | キーの一覧の出し入れ |
| `q` | 終了 |

### 検索（`F`）

<img src="readme/search.webp" width="800" alt="下の階層までの検索">

### タブと上下の分割（`o`・`_`）

<img src="readme/split.webp" width="800" alt="2 つのタブと上下に分けた画面">

### 合計サイズ（`z`・`Z`）

今いるフォルダの下を裏でたどって、フォルダごとの合計を求めます。計算中も終わったフォルダから順に並びが入れ替わります。
フォルダの右の欄は項目の数のままで、合計は下の帯と `i` の窓に出ます。`s`・`S` を押すと再帰的な合計を使わない普通の並べ方に戻ります。

- 大きさはファイルの長さ（`ls` と同じ見かけの大きさ）です。
- シンボリックリンクはたどりません。別のファイルシステム（`/proc` など）には入りません。
- ハードリンクは 1 回だけ数えます。

### root 権限で開く（`R`）

選んだフォルダを、`sudo` で起動し直した kozues で開きます。`q` で終わると元の画面に戻ります。
権限がなくて読めないフォルダで `Enter` を押したときも、root 権限で開くかを聞きます。開く前には必ず確認が出ます。

root 権限の画面は**読み取りのみ**です。コピー・切り取り・貼り付け・名前の変更・作成・ゴミ箱・元に戻す・ターミナル・ブックマークの追加は使えません。ファイルを開くときは、端末の `less` で見ることだけができます。
上の帯に赤い「root 権限」の表示が出ます。`q` で終了します。

`R` は kozues の本体を `sudo` で動かします。本体が自分のフォルダ（`~/.cargo/bin` など）にあると、そのファイルを書き換えられたときに root 権限で動いてしまいます。`R` を使うときは、本体を root の持ち物として置くのが安全です。

```sh
cargo build --release
sudo install -o root -g root -m 755 target/release/kozues /usr/local/bin/kozues
```

`~/.cargo/bin/kozues` が残っていると、`PATH` の順でそちらが先に使われることがあります。そのときは `cargo uninstall kozues` で削除してください。

詳しい手順は、[root 権限で開くための設定](docs/install.md#root-権限で開くための設定) にあります。

### ファイルを開く（`Enter`）

ファイルの上で `Enter` を押すと、開くアプリを選ぶ窓が出ます。`Enter` か番号（`1`〜`9`）で開きます。前に選んだアプリにカーソルが合います。

- 既定のアプリ（`xdg-open`）
- 端末のエディタ（`nano`・`vim`・`nvim`・`micro`・`emacs` のうち、入っている物）：その場で開き、終わるとツリーに戻ります
- VS Code（`code` が入っていれば）
- そのファイルの種類に登録されているアプリ（画像・動画・文書などのアプリ）

エディタと VS Code は、文字のファイルのときだけ出ます。

### 外部ストレージ（`e`・`E`）

`e` で、USB メモリなどの取り外せるストレージを開きます。1 つだけならすぐそこへ移り、2 つ以上なら一覧を出します。
マウントしていないときは、確かめてから `udisksctl` でマウントします（root 権限は要りません）。
`E` は、マウントしている全てのデバイスと場所の一覧です。

### ネットワーク（`N`）

`N` で、ネットワークの場所の一覧を出します。

- 保存した接続先：Dolphin の「ネットワークフォルダ」と同じ物（`~/.local/share/remoteview`）です。
- マウントしている物：cifs・nfs・sshfs などで、すでにマウントしている場所です。
- 見つかったサーバー：同じネットワークの SMB・SFTP・WebDAV・FTP のサーバーです（`avahi-browse` で約 3 秒探します）。

`Enter` で接続して、その場所へ移ります。`a` で URL（`smb://サーバー/共有`、`sftp://利用者@サーバー/場所` など）を入れると、保存して接続します。`D` で保存した接続先を消します。
接続には KDE の kio-fuse を使います。パスワードが要るときは KDE の入力画面が出ます。URL にはパスワードを書けません（ほかの利用者から見えることがあるため）。
root 権限の画面では使えません。

### 画面の表示

- 上の帯：場所・Git のブランチと状態・パッケージの版（`Cargo.toml` など）と言語の版（`rustc` など）、右端に並び方と、このソフトのメモリと CPU の使用量
- ツリーの右の欄：大きさ（フォルダは項目の数）・権限（`755` など）・更新日時
- 下の帯：選んだ物の種類・大きさ・更新日時・権限・所有者（`z`・`Z` のあとは、フォルダの合計も）

## 設定

`~/.config/kozues/config.toml`（`$XDG_CONFIG_HOME` があればその下）に書きます。書かなかった項目は既定の値になります。
例は `kozues --sample-config` で出せます。

```toml
icons = "nerd"          # "nerd"（Nerd Font のアイコン）か "plain"（アイコンなし）
show_hidden = false     # 隠しファイルを最初から出すか
sort = "name"           # "name"・"size"・"modified"・"extension"
sort_reverse = false    # 逆順にするか
dirs_first = true       # フォルダを先に並べるか
show_keys = true        # 画面の下にキーの一覧を出すか
preview = false         # 右のプレビューを最初から出すか
follow_shell = true     # ターミナルから戻ったとき、ターミナルで最後にいた場所へツリーを移すか
show_usage = true       # 上の帯の右に、このソフトのメモリと CPU の使用量を出すか
```

ブックマークは同じフォルダの `bookmarks.txt` に、1 行に 1 つずつ保存されます。

## 消し方について

`D` や `Delete` で消した物は、必ずゴミ箱へ送られます。完全に削除できるのは、ゴミ箱の窓（`G`）からだけです（確認が 2 回あります）。

<img src="readme/trash.webp" width="800" alt="ゴミ箱の中身の一覧">

## ライセンス

次のどちらかを選んで使えます。

- MIT License（[LICENSE-MIT](LICENSE-MIT)）
- Apache License 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
