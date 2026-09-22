# ComfyClient

[![CI](https://github.com/Zqsng6Zw/ComfyClient/actions/workflows/ci.yml/badge.svg)](https://github.com/Zqsng6Zw/ComfyClient/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

ComfyUI を非同期の入出力装置とみなし、ジョブの登録・実行・終了管理を行う Windows デスクトップアプリケーション。

ComfyUI は多彩な逐次処理に優れる一方、ワークフロー内でのフロー制御や
それ単体での堅牢なジョブ管理には向いていない。本ツールはその外側を担う。

![ComfyClient のメインウィンドウ](docs/images/main-window.png)

左からテンプレート一覧、ジョブ一覧、ジョブ詳細。下段に実行バーと接続状態。

上の画面では、シードの指定が「ランダム」のまま、一覧には**実行時に確定した値**
（`6575220024532010`）が出ている。指定と確定値を分けて持つことで、再実行すれば
新しいシードが引かれ、失敗時のリトライでは同じシードで再試行される。

## 主な機能

- **テンプレート化** — ComfyUI の Export (API) JSON から、ジョブごとに差し替えたい入力を
  型つきパラメータとして切り出す。モデル名やサンプラー名は ComfyUI から選択肢を取得する
- **ジョブ管理** — 未実行／実行中／実行完了／要確認の 4 状態。フィルタ・ソート・一括操作に対応し、
  実行完了のジョブも明示的に削除するまで残る
- **連続実行とリトライ** — 失敗を 5 種類に分類し、リトライして意味のあるものだけ再試行する。
  中断・停止、ComfyUI キューへの先読み投入にも対応
- **バッチ生成** — パラメータの直積、フォルダ走査、シードの連番・乱数から一括生成する
- **取り消せる削除** — 削除はごみ箱行きで、アプリを再起動しても戻せる
- **再現性** — ジョブは作成時点のテンプレートを丸ごと保持し、実行時に確定した値も記録する

## 使い方の流れ

### 1. ワークフローを Export (API) で書き出す

ComfyUI でワークフローを組み、**Export (API)** で JSON を保存する。

動作確認用に [examples/txt2img.api.json](examples/txt2img.api.json) を同梱している
（ComfyUI 標準の txt2img ワークフローを API 形式にしたもの）。

### 2. テンプレートを作る

左ペインの **＋** から JSON を取り込むと、パラメータ化できる入力が一覧される。
使いたいものをクリックして追加し、型・必須・既定値などを設定する。

![テンプレート編集画面](docs/images/template-editor.png)

- 左：ノードの入力一覧。`ckpt_name` のように ComfyUI が選択肢を持つ入力には
  **▼ 選択肢 72 件** と出る。追加すればドロップダウンになり、手入力のタイプミスがなくなる
- 中央：追加済みのパラメータ。📌 を付けたものはジョブ一覧に列として表示される
- 右：型・既定値・範囲などの設定。JSON Pointer で基本ソースのどこを差し替えるかが決まる

モデルを追加したあとは **選択肢を ComfyUI から更新** で取り直す。

### 3. ジョブを作る

**ジョブを追加** で単発のジョブを作る。テンプレートで定義したパラメータが、
型に応じた入力欄として並ぶ。

![ジョブ追加ダイアログ](docs/images/new-job.png)

同じ内容を複数まとめて作るなら **件数** を増やす。パラメータの組み合わせで
大量に作るなら **バッチ生成** を使う。

### 4. 実行する

ジョブを選んで **選択したジョブを実行**、または **未実行のジョブを実行**。
複数を選んだ場合は 1 件ずつ完了を待って順に実行し、失敗したものは設定した回数まで
リトライする。

「ランダムシードで 10 回」のように繰り返したい場合は、ジョブを選んで
**複製 / N 回…** から回数を指定する。コピーごとに別々のシードが焼き付けられるので、
一覧で値を見比べられ、リトライしても同じシードで再試行される。

## ComfyUI 側の注意

- 本ツールは ComfyUI に `--enable-cors-header` を要求しない（Rust 側から通信するため）
- ComfyUI の実行履歴 (`/history`) はインメモリで、ComfyUI を再起動すると失われる。
  そのため本ツールが実行中に落ちたあと ComfyUI も再起動された場合、ジョブは
  **要確認** 状態になる。出力を確認して「成功として確定」か「未実行に戻す」を選ぶ
  （自動で未実行に戻すと、完了済みジョブの再実行で出力を上書きしうるため）

## パラメータの型について

`LoadImage` のような標準ノードは ComfyUI の `input/` 内の相対ファイル名しか受け取らない。
一方 `VHS_LoadVideoPath` のようなノードは絶対パスを受け取る。この違いを型で分けている。

| 型 | 挙動 |
|---|---|
| `ファイルパス（絶対パス）` | 絶対パスをそのまま埋め込む |
| `ComfyUI 入力ファイル` | 実行前に `POST /upload/image` でアップロードし、返却名を埋め込む |

パスは生のまま入力・ドロップでき、JSON エスケープはツール側が吸収する。
既定でバックスラッシュを `/` に正規化する（設定で変更可）。

## データの保存場所

単独 exe 版・インストーラ版のどちらも同じ場所を使う（ユーザー単位）。

```
%APPDATA%\dev.comfyclient.desktop\
├── jobs.sqlite3              ジョブ・実行ログ・アップロードキャッシュ
├── settings.json             設定（初回保存時に作成）
└── templates\
    ├── *.jobtemplate.json    ジョブテンプレート
    └── .trash\               削除したテンプレート
```

フォルダ名がバンドル識別子なのは、インストーラのアンインストール処理が削除する
パスと一致させるため。別の場所に置くと「アプリケーションデータを削除」の
チェックが効かず、表示と挙動が食い違う。

このほか `%LOCALAPPDATA%\dev.comfyclient.desktop\EBWebView\` に WebView2 の
キャッシュが作られる。アプリの永続データは入っていないので削除してよい。

テンプレートは二重拡張子 `.jobtemplate.json` で保存され、基本ソース（ComfyUI の
Export (API) 出力）と区別できる。手で編集・コピー・バージョン管理できる。

### インストール／アンインストール時のデータ

| | 選択 | 既定 |
|---|---|---|
| アンインストール時 | 「アプリケーションデータを削除」チェックボックス | 残す |
| インストール時（既存データ検出） | 引き継ぐ／削除して新規に始める | 引き継ぐ |

既定はどちらもデータが残る側にしてある。インストール時の確認は
[src-tauri/nsis-hooks.nsh](src-tauri/nsis-hooks.nsh) で行う。

## 必要な環境

- Windows 10/11
- Node.js 20 以降
- Rust（stable, `x86_64-pc-windows-msvc`）
- Visual Studio Build Tools（C++ ワークロード）
- WebView2 ランタイム（Windows 11 は標準搭載）

## セットアップ・開発・ビルド

```powershell
npm install

npm run app:dev               # Vite + Tauri を起動（ホットリロードあり）

npm run app:build             # NSIS インストーラを作成
npx tauri build --no-bundle   # 実行ファイルのみ
```

成果物は以下に出力される。

| 成果物 | パス | サイズ |
|---|---|---|
| 実行ファイル | `src-tauri/target/release/comfyclient.exe` | 約 7.5 MB |
| インストーラ | `src-tauri/target/release/bundle/nsis/ComfyClient_0.1.0_x64-setup.exe` | 約 3.0 MB |

初回の `app:build` では NSIS ツールチェーンが自動ダウンロードされる。
リリースプロファイルは LTO 有効・`codegen-units = 1` のため、
コンパイルに 2 分程度かかる。

```powershell
npx tsc --noEmit                      # フロントエンドの型チェック
cd src-tauri; cargo fmt --check       # 整形の確認
cd src-tauri; cargo clippy --all-targets -- -D warnings
cd src-tauri; cargo test --lib        # バックエンドの単体テスト
```

## リリース

`main` への push と PR で [CI](.github/workflows/ci.yml) が走り、型チェック・
`rustfmt`・`clippy`・テストを確認する。インストーラは作らない。

配布物を出すときはタグを打つ。[Release ワークフロー](.github/workflows/release.yml)
がインストーラをビルドし、Releases に下書きとして添付する。

```powershell
# 3 ファイルの version を揃えてから
#   package.json / src-tauri/tauri.conf.json / src-tauri/Cargo.toml
git tag v0.1.0
git push origin v0.1.0
```

タグ名と 3 ファイルの `version` が食い違う場合はビルド前に失敗する。
下書きの内容を確認してから GitHub 上で publish する。

インストーラは**コード署名していない**ため、実行時に Windows SmartScreen が
「発行元不明」の警告を出す。改ざん検知の手がかりとして SHA256 を
`SHA256SUMS.txt` として添付している。

Actions の「Run workflow」から手動実行すると、Release を作らずに
インストーラだけをアーティファクトとして残す（リリース前の確認用）。

## 構成

仕様は [SPEC.md](SPEC.md) を参照。

| 層 | 技術 |
|---|---|
| アプリケーションシェル | Tauri v2 |
| バックエンド（ジョブ実行・永続化・API 通信） | Rust |
| フロントエンド | TypeScript + React + Vite |
| 永続化 | SQLite（ジョブ）＋ JSON ファイル（テンプレート） |

ジョブの状態遷移・永続化・ComfyUI との通信はすべて Rust 側（コア）が所有する。
フロントエンドは表示と入力のみを担い、状態の真実の情報源を持たない。

```
src/                      フロントエンド
├── api.ts                Tauri コマンドの薄いラッパ（UI は必ずここを経由）
├── types.ts              Rust 側モデルと対応する型定義
├── dragdrop.ts           ネイティブ D&D をフィールド単位に振り分ける
├── format.ts             表示整形
└── components/           UI コンポーネント

src-tauri/src/            バックエンド
├── model.rs              ドメインモデル（Job / JobTemplate / ParamDef …）
├── settings.rs           設定 (SPEC §10)
├── db.rs                 SQLite 永続化 (SPEC §4.2)
├── template.rs           テンプレートのファイル入出力 (SPEC §4.1)
├── resolve.rs            JSON Pointer 適用・検証・seed 解決 (SPEC §5, §6.3)
├── comfy/client.rs       ComfyUI HTTP API (SPEC §3.1, §3.2)
├── comfy/ws.rs           WebSocket 監視 (SPEC §3.3)
├── runner.rs             実行エンジン・リトライ・状態復元 (SPEC §6, §7)
├── batch.rs              バッチ生成 (SPEC §9)
├── commands.rs           Tauri コマンド
└── state.rs              共有状態とイベント発行
```

## ライセンス

[MIT License](LICENSE)

本ツールは ComfyUI の外部クライアントであり、ComfyUI 本体を同梱しない。
ComfyUI は別途用意すること。
