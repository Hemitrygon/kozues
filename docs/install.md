# kozues のインストールと設定（詳しい手順）

kozuesインストールの詳細な手順です。
次の 3 つに分かれています。必要な所だけ読んでもかまいません。

1. [インストール](#インストール)：kozuesの起動
2. [シェルとの連携](#シェルとの連携)：kozues を終了したとき、ターミナルもその場所へ移るように
3. [root 権限で開くための設定](#root-権限で開くための設定)：権限がなくて開けないフォルダを、`R` で見られるようにする

---

## インストール

### 1. 必要な物

| 名前 | 目的 |
| --- | --- |
| git | kozues のソースコード取得 |
| C のコンパイラー（gcc など） | Rust のプログラムの仕上げに使う |
| Rust（`cargo`） | kozues を作る。**1.91 以上**が必要 |

git と C のコンパイラーがない場合は、使っている Linux に合わせて実行してください。

```sh
# Fedora
sudo dnf install git gcc

# Ubuntu・Debian・Linux Mint など
sudo apt update
sudo apt install git build-essential curl

# Arch Linux・Manjaro など
sudo pacman -S --needed git base-devel
```

### 2. Rust を入れる

Rust は、公式の rustup で入れるのがおすすめです（Linux の配布元の Rust は版が古いことがあります）。

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

選択が表示されたら、そのまま `Enter` を押します（「1) Proceed with standard installation」が選ばれます）。
終わったら、**ターミナルを一度閉じて、開き直します**。

入ったかどうかは、次のコマンドで確かめます。版の番号が出れば成功です。

```sh
cargo --version
```

番号が 1.91 より古いときは、次のコマンドで新しくします。

```sh
rustup update
```

### 3. kozues を取ってくる

ソースコードを取ってきます。取ってきたフォルダは、あとで kozues を新しくするときにも使うので、消さずに置いておきます。

```sh
cd ~
git clone https://github.com/Hemitrygon/kozues.git
cd kozues
```

> git を使わずに、[Releases](https://github.com/Hemitrygon/kozues/releases) からソースコードの ZIP か TAR.GZ を落として展開してもかまいません。そのときは、展開したフォルダの中で次の手順を続けます。

### 4. 作って入れる

`kozues` のフォルダの中で、次のコマンドを打ちます。

```sh
cargo install --path .
```

最初は、必要な部品を集めて作るので、数分かかります。最後に `Installed package` と出れば成功です。
kozues は `~/.cargo/bin/kozues` に入ります。

### 5. 起動してみる

```sh
kozues
```

- 画面の中を、`t`・`d`（または `↑`・`↓`）で上下に動きます。`Enter` で入り、`Esc` で出ます。
- `?` で、使えるキーの一覧を出し入れできます。
- `q` で終了します。

**「コマンドが見つかりません」（command not found）と出るとき**は、`~/.cargo/bin` がコマンドを探す場所（`PATH`）に入っていません。ターミナルを開き直してから、もう一度試してください。それでも出るときは、次の 1 行を打ってから、ターミナルを開き直します。

```sh
# zsh を使っている人
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.zshrc

# bash を使っている人
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.bashrc
```

zsh と bash のどちらを使っているかは、[シェルとの連携](#シェルとの連携)の最初で調べ方を説明しています。

**アイコンが「?」や四角になるとき**は、[Nerd Font](https://www.nerdfonts.com/) が入っていません。フォントを入れてターミナルのフォントに選ぶか、アイコンなしで起動します。

```sh
kozues --plain
```

### kozues の更新

取ってきた `kozues` のフォルダで、最新のソースコードを取ってきて、作り直します。

```sh
cd ~/kozues
git pull
cargo install --path .
```

[root 権限で開くための設定](#root-権限で開くための設定)をした人は、`cargo install` の代わりに、その節の「kozues の更新」の手順を使ってください。

### kozues をアンインストール

```sh
cargo uninstall kozues
```

設定とブックマークも消すときは、`~/.config/kozues` のフォルダを消します。

---

## シェルとの連携

ふつうに `kozues` で起動すると、`q` で終了したあと、ターミナルは**起動する前の場所**に戻ります。
この設定をすると、`kz` で起動して `q` で終了したとき、ターミナルも**kozues でカーソルがあったフォルダ**へ移ります（カーソルがファイルの上なら、そのファイルが入っているフォルダ）。

> なぜ設定が要るのか：ターミナルの今いる場所は、そのターミナル（シェル）の中でしか変えられません。そこで、シェルに `kz` という小さな関数を足し、kozues が終わったあとに、シェル自身にその場所へ移ってもらいます。

### 1. 使っているシェルを調べる

```sh
echo $SHELL
```

- `/bin/zsh` や `/usr/bin/zsh` と出たら **zsh** です。
- `/bin/bash` や `/usr/bin/bash` と出たら **bash** です。

### 2. 設定ファイルに 1 行足す

シェルは、開くたびに設定ファイル（zsh なら `~/.zshrc`、bash なら `~/.bashrc`）を読み込みます。そこに 1 行足します。

いちばん簡単なのは、次のコマンドをそのまま打つ方法です。

```sh
# zsh の人
echo 'eval "$(kozues --init zsh)"' >> ~/.zshrc

# bash の人
echo 'eval "$(kozues --init bash)"' >> ~/.bashrc
```

> `>>` は「ファイルの最後に書き足す」という意味です。`>` を 1 つだけにすると、**ファイルの中身が全て消えて**この 1 行だけになるので、必ず 2 つ書いてください。

エディターで開いて、最後の行に書き足してもかまいません（bash の人は `~/.bashrc` に `eval "$(kozues --init bash)"` と書きます）。

### 3. 読み込み直して確認

ターミナルを閉じて開き直します。開き直したら、次のコマンドで確かめます。

```sh
type kz
```

`kz is a shell function`（bash では `kz is a function` や「kz は関数です」）のように出れば成功です。

### 4. 使ってみる

```sh
kz
```

kozues の中で好きなフォルダへ動き、`q` で終了します。ターミナルの場所がそのフォルダに変わっていれば成功です（`pwd` で今の場所が出ます）。
`kz` には、`kozues` と同じオプションや場所を書けます（例：`kz ~/Downloads`）。

**うまくいかないとき**

- `kz: command not found` と出る：設定ファイルに書いた行の綴りを確かめ、ターミナルを開き直してください。
- `kozues: command not found` と出る：先に[インストール](#インストール)の「起動してみる」を確かめてください。`PATH` を足す行（`export PATH=...`）は、`eval` の行より**上**に書きます。

---

## root 権限で開くための設定

権限がなくて開けないフォルダ（ほかのユーザーのフォルダや、システムのフォルダなど）は、`R` を押すと **root 権限**（管理者の権限）の kozues で開けます。root 権限の画面は**読み取りのみ**で、ファイルを変える操作はできません。

この機能は、そのままでも使えます。ただ、安全に使うために、次の設定をおすすめします。

### なぜ設定が要るのか

`R` を押すと、kozues は**今動いている kozues の本体のファイル**を、`sudo` を使って root 権限で動かします。
`cargo install` で入れた本体は、自分のフォルダ（`~/.cargo/bin/kozues`）にあり、自分の権限で書き換えられます。もし悪意のあるプログラムがこのファイルを書き換えていると、`R` を押したときに、**悪意のあるプログラムが root 権限で動いてしまいます**。

そこで、本体を **root しか書き換えられない場所**（`/usr/local/bin`）に置きます。こうすると、自分の権限で動くプログラムからは、本体を書き換えられません。

### 1. 本体を作る

取ってきた `kozues` のフォルダで、本体を作ります。

```sh
cd ~/kozues
cargo build --release
```

できた本体は `target/release/kozues` にあります。

### 2. root の持ち物として置く

```sh
sudo install -o root -g root -m 755 target/release/kozues /usr/local/bin/kozues
```

このコマンドの意味は次のとおりです。

| 部分 | 意味 |
| --- | --- |
| `sudo` | root の権限で動かす（パスワードを聞かれます） |
| `install` | ファイルを写して置く |
| `-o root -g root` | 持ち主を root にする |
| `-m 755` | 誰でも動かせるが、書き換えられるのは持ち主（root）だけにする |
| `target/release/kozues` | 写す元（さっき作った本体） |
| `/usr/local/bin/kozues` | 置く場所 |

### 3. 自分のフォルダの本体を消す

`~/.cargo/bin/kozues` が残っていると、コマンドを探す順番の都合で、そちらが先に使われてしまいます。消しておきます。

```sh
cargo uninstall kozues
```

消したら、シェルが覚えている場所を忘れさせます（またはターミナルを開き直します）。

```sh
# zsh の人
rehash

# bash の人
hash -r
```

### 4. 確かめる

```sh
type -a kozues
```

出た行が `/usr/local/bin/kozues` だけなら成功です（Fedora などでは `/usr/local/sbin/kozues` の行も出ますが、同じファイルなので問題ありません）。`~/.cargo/bin/kozues` の行も出るときは、手順 3 をやり直してください。

次のコマンドで、持ち主が root になっていることも確かめられます。

```sh
ls -l /usr/local/bin/kozues
```

`-rwxr-xr-x. 1 root root …` のように、`root root` と出れば大丈夫です。

### 5. 使ってみる

1. `kozues`（または `kz`）で起動します。
2. 開きたいフォルダにカーソルを合わせて、`R` を押します。権限がなくて開けないフォルダで `Enter` を押したときも、root 権限で開くかを聞かれます。
3. 確認が出たら、`Enter`（または `y`）を押します。
4. ターミナルに戻って `sudo` のパスワードを聞かれたら、自分のパスワードを打ちます。
5. 上の帯に赤い「root 権限」の表示が出た kozues が開きます。見終わったら `q` で終了すると、元の kozues に戻ります。

### kozues の更新

この設定をしたあとは、`cargo install` は使いません（使うと `~/.cargo/bin` にまた本体ができてしまいます）。代わりに、次の手順で新しくします。

```sh
cd ~/kozues
git pull
cargo build --release
sudo install -o root -g root -m 755 target/release/kozues /usr/local/bin/kozues
```

### この設定をやめるとき

```sh
sudo rm /usr/local/bin/kozues
```

そのあと、[インストール](#インストール)の手順 4（`cargo install --path .`）で、自分のフォルダに入れ直します。
