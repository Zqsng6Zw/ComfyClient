# SPEC.md

## ComfyUI API を使用したジョブ管理ツール

ComfyUI は多彩な逐次処理に優れるが、ワークフロー内でのフロー制御やそれ単体での堅牢なジョブ管理等には向いていない。
そこで、ComfyUI を単なる非同期の入出力装置とみなし、ジョブの登録や実行・終了管理などを行う外部ツールを作成する。

---

## 1. プラットフォームと技術スタック

### 1.1 形態：デスクトップアプリケーション

本ツールは **Windows デスクトップアプリケーション**として実装する。ブラウザ単体の Web アプリは採用しない。理由：

- 本仕様の中核である「ローカルの絶対パスを ComfyUI に渡す」（§5.3 `filePath` 型）が、ブラウザのサンドボックス制約により実現できない。`<input type="file">` も Drag & Drop も `File` オブジェクトしか返さず、File System Access API を用いてもファイルシステム上の絶対パスは取得できない。
- ComfyUI はデフォルトで CORS ヘッダを返さない（`--enable-cors-header` が必要）。ブラウザから直接 API を叩くには ComfyUI 側の起動オプション変更を利用者に強制することになる。
- 複数タブ／複数ウィンドウで開かれた場合に、ジョブの二重実行を防ぐ単一インスタンス制約をかけられない。

### 1.2 スタック

| 層 | 採用技術 |
|---|---|
| アプリケーションシェル | Tauri v2 |
| バックエンド（ジョブランナー・永続化・API 通信） | Rust |
| フロントエンド（UI） | TypeScript + React |
| 永続化 | SQLite（ジョブ）＋ JSON ファイル（ジョブテンプレート） |
| HTTP / WebSocket | `reqwest` / `tokio-tungstenite` |

**役割分担の原則**：ジョブの実行・状態遷移・永続化はすべて Rust 側（以下「コア」）が所有する。フロントエンドは表示と入力のみを担い、状態の真実の情報源を持たない。これにより、将来的にコアをライブラリとして切り出し CLI 版を作ることが可能になる。

### 1.3 データ配置

```
%APPDATA%/<バンドル識別子>/          … 例: %APPDATA%/dev.comfyclient.desktop/
├── jobs.sqlite3              … ジョブ・実行ログ・アップロードキャッシュ
├── settings.json             … アプリケーション設定
└── templates/
    ├── *.jobtemplate.json    … ジョブテンプレート
    └── .trash/               … 削除したテンプレート（§4.5）
```

`settings.json` は初回保存時に作成される（未作成なら既定値で動作する）。

テンプレートをファイルとして外出しするのは、利用者が手で編集・コピー・バージョン管理・共有できるようにするため。格納ディレクトリは設定で変更可能とする。

**フォルダ名はバンドル識別子に一致させる。** 読みやすい名前（`%APPDATA%/ComfyClient/`）を使うこともできるが、インストーラのアンインストール処理が削除するのは識別子のパスであり、別の場所に置くと「アプリケーションデータを削除」のチェックが効かない。表示と挙動の食い違いは、フォルダ名の読みやすさより混乱を招く。

このほか、WebView2 が `%LOCALAPPDATA%/<バンドル識別子>/EBWebView/` にキャッシュを作る。アプリの永続データはここに置かない（ブラウザストレージを使わない）ため、削除しても再生成されるだけで影響はない。

### 1.4 インストーラの挙動

配布形式は NSIS インストーラ（`installMode: currentUser`、管理者権限不要）とする。

| | 場所 |
|---|---|
| インストール先 | `%LOCALAPPDATA%/<製品名>/` |
| アンインストール情報 | `HKCU/Software/Microsoft/Windows/CurrentVersion/Uninstall/<製品名>` |

**データを残すかは利用者が選ぶ。**

- **アンインストール時**：「アプリケーションデータを削除」チェックボックスで選ぶ。**既定は未チェック（残す）**
- **インストール時**：既存データを検出したら引き継ぐか削除するかを尋ねる。**既定は引き継ぐ**（サイレントインストール時もこちら）

いずれも既定をデータが残る側にするのは、取り消せない操作を黙って行わないため（§4.5 と同じ考え方）。インストール時の確認は NSIS のインストーラフック（`src-tauri/nsis-hooks.nsh`）で行う。

---

## 2. 用語定義

| 用語 | 定義 |
|---|---|
| **基本ソース** | ComfyUI の Export (API) で出力される JSON 形式のワークフロー。`POST /prompt` の `prompt` フィールドにそのまま投入可能な形。 |
| **ジョブテンプレート** | 基本ソースに対し、JSON Pointer で指定した箇所を差し替えるためのパラメータ定義（メタ情報）を付与したもの。基本ソースを内包し、`*.jobtemplate.json` として保存される。 |
| **ジョブ** | ジョブテンプレートを選択し、そのパラメータに具体的な値を設定したもの。ツール内で永続化・管理される実行単位。 |
| **解決済みプロンプト** | ジョブの値をテンプレートの基本ソースに適用して得られる、ComfyUI に投入可能な最終的な JSON。 |

### 2.1 JSON Pointer に統一

パラメータの位置指定には **JSON Pointer（RFC 6901）を用いる**。JSONPath は採用しない。JSONPath はクエリ言語であり一つの式が複数箇所にマッチしうるため、値の一意な置換には適さないため。

例：`/1/inputs/video`、`/14/inputs/seed`

---

## 3. ComfyUI API 連携仕様

### 3.1 接続設定

設定値として保持するのは**ベース URL**（既定 `http://127.0.0.1:8188`）であり、特定のエンドポイントではない。ジョブ管理には `/prompt` 以外に複数のエンドポイントが必要なため。

ComfyUI にはコア API としての明確なバージョニング（`v1` 等）は存在しない。ただし新しめのバージョンでは全ルートが `/api/` プレフィックス付きでも提供される。そのため**起動時および接続設定変更時にプレフィックスをプローブする**：

1. `GET {base}/api/system_stats` を試行 → 成功すれば以降 `/api/` プレフィックスを使用
2. 失敗すれば `GET {base}/system_stats` を試行 → 成功すればプレフィックスなしを使用
3. 双方失敗すれば接続エラーとして UI に表示

設定で `auto` / `none` / `/api` を明示的に選択できるものとし、既定は `auto`。

### 3.2 使用するエンドポイント

| 用途 | エンドポイント | 備考 |
|---|---|---|
| ジョブ投入 | `POST {base}/prompt` | Body: `{"prompt": {...}, "client_id": "<uuid>"}`<br>成功: `{"prompt_id", "number", "node_errors"}`<br>検証失敗: HTTP 400 + `{"error", "node_errors"}` |
| 実行結果取得 | `GET {base}/history/{prompt_id}` | `status.status_str`（`"success"` / `"error"`）、`status.completed`、`status.messages`、`outputs` |
| キュー状態 | `GET {base}/queue` | `queue_running` / `queue_pending` |
| キュー残数 | `GET {base}/prompt` | `exec_info.queue_remaining` |
| 実行中断 | `POST {base}/interrupt` | 実行中のジョブを中断 |
| キューから削除 | `POST {base}/queue` | Body: `{"delete": ["<prompt_id>"]}` |
| 進捗実況 | `WS {base}/ws?clientId=<uuid>` | `executing` / `progress` / `executed` / `execution_error` / `execution_interrupted` / `execution_cached` |
| 出力の表示 | `GET {base}/view?filename=&subfolder=&type=output` | サムネイル・プレビュー用 |
| 入力ファイルのアップロード | `POST {base}/upload/image` | `comfyInputFile` 型（§5.3）で使用 |
| ノード定義の取得 | `GET {base}/object_info` | パラメータ定義時の入力補助（§5.5）で使用 |

### 3.3 完了検知：WebSocket ＋ ポーリングのハイブリッド

単一手段では取りこぼしが発生するため、両方を併用する。

- **主：WebSocket**
  アプリ起動時に UUID を `client_id` として生成し、`/ws?clientId=<uuid>` に接続を維持する。**`POST /prompt` には必ず同じ `client_id` を含める**。これを省略するとイベントがジョブに紐づかず、進捗表示も完了検知もできない。
  - `executing` で `node` が `null` → そのジョブの実行完了
  - `progress` → 進捗バーの更新
  - `execution_error` → 実行時エラー。`exception_message` 等をログに保存
  - `execution_interrupted` → 中断
- **従：`GET /history/{prompt_id}` のポーリング**
  既定 2 秒間隔（設定可能）。WebSocket の切断中・再接続直後の取りこぼしを埋める。**最終的な成否判定は必ず `/history` の `status.status_str` を正とする**。WebSocket はあくまで低遅延通知の手段と位置づける。

WebSocket が切断された場合は指数バックオフで再接続を試み、その間もポーリングは継続する。

### 3.4 失敗の分類

リトライ要否が分類ごとに異なるため、失敗を単一の「失敗」として扱わない。

| 分類 | 識別方法 | 例 | リトライ |
|---|---|---|---|
| `validation` | `POST /prompt` が HTTP 400／`node_errors` が非空 | ポインタ先の値が不正、モデルファイル未配置、必須入力欠落 | **しない**（即座に失敗確定） |
| `connection` | HTTP 送信失敗、タイムアウト、接続拒否 | ComfyUI が未起動、ネットワーク断 | する |
| `runtime` | `execution_error` イベント／`status_str == "error"` | VRAM OOM、ノード内例外、入力ファイルが読めない | する |
| `interrupted` | `execution_interrupted`／利用者による中断 | 利用者の明示的な中断操作 | **しない**（状態を「未実行」に戻す） |
| `unknown` | 上記以外・判定不能 | — | する（`connection` と同じ扱い） |

`validation` をリトライ対象から外すのは、パス誤記や設定ミスのジョブを無意味に N 回投入することを防ぐため。

---

## 4. データモデル

### 4.1 ジョブテンプレート（`*.jobtemplate.json`）

基本ソース（Export (API) の生 JSON）と区別するため、二重拡張子 `.jobtemplate.json` を用いる。

```jsonc
{
  "formatVersion": 1,
  "id": "e3b0c442-...",
  "name": "動画 i2v ワークフロー",
  "description": "入力動画と参照画像から動画を生成する",
  "createdAt": "2026-09-22T10:00:00+09:00",
  "updatedAt": "2026-09-22T10:00:00+09:00",

  // ComfyUI の Export (API) 出力をそのまま格納
  "source": {
    "1": { "inputs": { "video": "C:/tmp/placeholder.mp4" }, "class_type": "VHS_LoadVideoPath" },
    "14": { "inputs": { "seed": 0, "steps": 20 }, "class_type": "KSampler" }
  },

  "parameters": [
    {
      "id": "p-0001",
      "pointer": "/1/inputs/video",
      "label": "入力動画",
      "type": "filePath",
      "required": true,
      "default": "",
      "group": "入力",
      "order": 0,
      "options": {
        "extensions": ["mp4", "mov", "webm"],
        "mustExist": true
      }
    },
    {
      "id": "p-0002",
      "pointer": "/14/inputs/seed",
      "label": "シード",
      "type": "seed",
      "required": true,
      "default": { "mode": "random" },
      "group": "生成",
      "order": 1
    }
  ],

  "defaults": {
    "maxRetry": 2
  }
}
```

**不変条件**：`parameters[].pointer` は `source` 内に実在するパスでなければならない。テンプレート保存時および読み込み時に検証し、解決できないポインタがある場合は当該テンプレートを「破損」として UI に明示する（読み込み自体は行い、修復を可能にする）。

### 4.2 ジョブ（SQLite）

```sql
CREATE TABLE jobs (
  id                 TEXT PRIMARY KEY,
  name               TEXT NOT NULL,
  template_id        TEXT NOT NULL,
  template_name      TEXT NOT NULL,   -- 表示用スナップショット
  template_snapshot  TEXT NOT NULL,   -- JSON: 作成時点のテンプレート全体
  param_values       TEXT NOT NULL,   -- JSON: 利用者の「指定」。実行しても書き換えない
  resolved_values    TEXT,            -- JSON: 実行時に「確定した値」（random シードの抽選結果など）
  resolved_prompt    TEXT,            -- JSON: 実行時に確定した投入済み JSON

  state              TEXT NOT NULL,   -- pending | running | completed | unknown
  result             TEXT,            -- success | failure （state=completed のとき）
  failure_kind       TEXT,            -- validation | connection | runtime | interrupted | unknown

  prompt_id          TEXT,            -- ComfyUI が払い出した prompt_id
  client_id          TEXT,            -- 投入時の client_id
  attempt            INTEGER NOT NULL DEFAULT 0,
  max_retry          INTEGER NOT NULL DEFAULT 2,
  priority           INTEGER NOT NULL DEFAULT 0,

  error_message      TEXT,            -- 失敗時の詳細（status.messages 等）
  outputs            TEXT,            -- JSON: /history の outputs

  created_at         TEXT NOT NULL,
  updated_at         TEXT NOT NULL,
  deleted_at         TEXT,            -- ごみ箱に入れた時刻（§4.5）
  started_at         TEXT,
  finished_at        TEXT,
  duration_ms        INTEGER
);

CREATE INDEX idx_jobs_state ON jobs(state, result);
CREATE INDEX idx_jobs_template ON jobs(template_id);
CREATE INDEX idx_jobs_created ON jobs(created_at);
```

ジョブ数が数千規模になってもフィルタ・ソート（§7.2）が破綻しないよう、SQLite を採用しインデックスを張る。

### 4.3 テンプレートのスナップショット保持

**ジョブは作成時点のテンプレート全体を `template_snapshot` としてコピー保持する。** テンプレートへの参照だけを持つ方式は採らない。

理由：
- テンプレートを後から編集・削除しても、既存ジョブの再現性・再実行可能性が壊れない。
- 過去の実行結果が「どの定義で実行されたか」を後から追跡できる。

UI 上は、参照元テンプレートが更新されている場合に「テンプレートが更新されています／最新定義で作り直す」をジョブ詳細に表示し、利用者の明示的な操作で追従させる。

### 4.4 「指定」と「確定値」の分離

**`param_values`（指定）は実行によって書き換えない。** 実行時に確定した値は `resolved_values` に別途記録する。

`seed` の `random` のように「実行時に決まる」パラメータがあるため、両者を同じ場所に持つと指定そのものが失われる。分離することで以下が成り立つ：

| | 挙動 |
|---|---|
| 再実行 | 指定が `random` のままなので、新しいシードが引かれる |
| リトライ | `resolved_values` を使い回すので、**同じ入力で再試行される**（§6.4） |
| 追跡 | 実際にどの値で実行されたかが残る。ジョブ一覧の列と詳細に表示する |

`resolved_values` は以下のタイミングで破棄する。いずれも「次の実行は最初からやり直す」ケースであり、確定値を残すと未実行なのに古い値が見えて紛らわしいため：

- ジョブを未実行に戻したとき（明示的な操作、中断、後続の中止）
- ジョブを複製したとき

### 4.5 削除は取り消せること

**削除操作はすべて取り消せる。確認ダイアログは物理削除にのみ出す。**

毎回の確認ダイアログは、慣れると読まずに通してしまうため誤削除を実際には防げない。一方で取り消し手段は、誤操作が起きたときにだけコストを払えばよい。

| 対象 | 削除の実体 | 取り消し |
|---|---|---|
| ジョブ | `deleted_at` を立てる論理削除 | 「元に戻す」／ごみ箱ビューから復元 |
| テンプレート | `templates/.trash/` へファイル移動 | 「元に戻す」 |
| テンプレートのパラメータ | 編集中の状態変更（保存するまで未確定） | 「元に戻す」 |

- 削除直後にトーストで「元に戻す」を提示する。表示時間は通常の通知より長くとる
- ジョブのごみ箱はフィルタバーのトグルで一覧できる。**アプリを再起動しても残る**
- ごみ箱のジョブは実行対象・集計・検索のいずれからも除外する。実行するには戻す必要がある
- **物理削除（「完全に削除」「ごみ箱を空にする」）は取り消せないため、確認ダイアログを出す**

---

## 5. パラメータの疑似型

JSON Pointer で指定した各パラメータには、入力補助のための疑似的な型を設定できる。

### 5.1 型カタログ

| 型 | UI | `options` | 解決後の値 |
|---|---|---|---|
| `string` | 単一行テキスト | `maxLength`, `pattern` | 文字列 |
| `text` | 複数行テキスト（プロンプト用） | `rows` | 文字列 |
| `int` | 数値入力＋スピナー | `min`, `max`, `step` | 整数 |
| `float` | 数値入力＋スライダー | `min`, `max`, `step`, `precision` | 数値 |
| `bool` | チェックボックス | — | 真偽値 |
| `enum` | ドロップダウン | `choices[]`, `choicesFrom`（§5.5） | 文字列 |
| `seed` | 専用ウィジェット（§5.2） | `min`, `max` | 整数 |
| `color` | カラーピッカー | `format`: `"hex"` \| `"hexNoHash"` \| `"rgbTuple"` | 形式に応じた文字列／配列 |
| `filePath` | ファイルピッカー＋D&D（§5.3） | `extensions[]`, `mustExist` | 絶対パス文字列 |
| `dirPath` | フォルダピッカー＋D&D | `mustExist` | 絶対パス文字列 |
| `comfyInputFile` | ファイルピッカー＋D&D（§5.3） | `extensions[]` | ComfyUI `input/` 内の相対ファイル名 |

### 5.2 `seed` 型

本ツールの価値の中核となる型であり、単なる整数入力としては扱わない。ジョブごとに以下のモードを選択できる：

- `fixed`：固定値
- `random`：**ジョブの実行直前**に `[min, max]` の範囲で乱数生成（既定 `0` 〜 `2^53-1`）
- `increment` / `decrement`：バッチ生成時（§8）に基準値から連番で割り当て

`random` を実行直前に解決した場合、**確定した値は `resolved_values` と `resolved_prompt` に記録される**ため、後から同じ結果を再現できる。指定そのものは `random` のまま残る（§4.4）。

**範囲の上限は `2^53-1` で頭打ちにする。** ComfyUI は `/object_info` で seed の上限に u64 最大値（約 1.8×10^19）を申告してくるが、その範囲の値は JSON を経由して UI に渡る際に誤差が出る。

#### 「ランダムシードで N 回実行したい」場合

**ジョブを N 個に複製し、各コピーにシードを固定する方式を採る。** 1 ジョブを N 回実行する方式は採らない。

| | 事前展開（採用） | 1 ジョブを N 回実行（不採用） |
|---|---|---|
| リトライ | 同じシードで再試行される | VRAM OOM 等でリトライすると別の絵になり、再試行にならない |
| データモデル | 1 ジョブ 1 実行のまま | `prompt_id` / `outputs` / `result` 等をすべて配列化する必要がある |
| 状態表現 | 成功／失敗が一意 | 「10 回中 3 回失敗」を単一の状態で表せない |
| 個別操作 | 1 件だけ再実行・複製・削除できる | 実行単位を個別に扱えない |
| 可視性 | 実行前に一覧でシードを見比べられる | 実行するまで分からない |

UI では「複製 / N 回…」で回数を指定する。バッチ生成（§9）の `randomSeed` 軸でも同じことができる。

**シードの再抽選は複製の既定動作にしない。** 抽選して `fixed` に焼き付ける操作は `random` という指定そのものを失わせるため、利用者が明示したときだけ行う。複製ダイアログのチェックボックスは、複製数が 2 以上のときだけ既定で有効になる（コピーごとに別々のシードを配るのが目的であり、1 件の複製では意味がないため）。ジョブ詳細の「複製」は指定をそのまま写す。

動的な `random` 指定も残す。「毎回違えば何でもよい」使い捨ての実行では、複製せずそのまま繰り返し実行すればよい。

### 5.3 ファイル系の型と Drag & Drop

ComfyUI のノードには絶対パスを受け取るものと、ComfyUI の `input/` ディレクトリ内の相対ファイル名しか受け取らないものの両方が存在する。両者を型として区別する。

| 型 | 対象ノード例 | 挙動 |
|---|---|---|
| `filePath` | `VHS_LoadVideoPath`、その他パスを直接取るノード | 絶対パスをそのまま埋め込む |
| `comfyInputFile` | 標準 `LoadImage`、`LoadAudio` 等 | ジョブ実行前に `POST /upload/image` でアップロードし、返却されたファイル名を埋め込む。同一ファイルの重複アップロードはハッシュで抑止する |

**Drag & Drop**：Tauri の `tauri://drag-drop` イベントが渡す `paths`（絶対パスの配列）を使用する。ファイルピッカーは `tauri-plugin-dialog` の OS ネイティブダイアログを用いる。

**Windows パスの扱い**：利用者には `C:\tmp\input.mp4` のような生のパスを入力・ドロップさせ、JSON へのエスケープ（`C:\\tmp\\input.mp4`）はツール側が吸収する。加えて、多くのノードが `/` 区切りを受け付けるため、設定で「バックスラッシュを `/` に正規化する」を選択可能とする（既定：有効）。

### 5.4 検証

- `required` なパラメータが未入力のジョブは実行できない（UI 上で実行ボタンを無効化し、理由を表示）。
- `mustExist` が真の `filePath` / `dirPath` は、**実行直前にコアが存在確認を行う**。存在しない場合は `validation` 失敗として即座に確定させ、ComfyUI への投入を行わない。
- `min` / `max` / `pattern` はフォーム入力時にリアルタイム検証する。

### 5.5 `object_info` による入力補助

テンプレート編集時に `GET /object_info` を取得し、ポインタ先のノードの `class_type` から入力仕様を引き当てる。`ckpt_name` や `sampler_name` のようにモデル名を手入力させると、区切り文字やスペルの誤りで `validation` 失敗を招くため。

ComfyUI の入力定義は `[型または選択肢リスト, オプション]` という形をしている：

```jsonc
// 選択肢つき（combo）
"ckpt_name": [["SD15\\foo.safetensors", "SDXL\\bar.safetensors", …], { "tooltip": "…" }]
// 型つき
"cfg":       ["FLOAT", { "default": 8.0, "min": 0.0, "max": 100.0, "step": 0.1 }]
```

第 1 要素が配列なら選択肢、文字列なら型名として扱い、以下を自動適用する：

| 申告内容 | 反映先 |
|---|---|
| 選択肢リスト | `enum` 型 + `options.choices` |
| `INT` / `FLOAT` / `BOOLEAN` | 対応する型 |
| `STRING` + `multiline` | `text` 型 |
| `min` / `max` / `step` | `options`（`seed` の上限は `2^53-1` で頭打ち、§5.2） |
| `tooltip` | 編集画面のヒント表示 |

ただし利用者が明示的に選んだ型（`seed` / `filePath` / `dirPath` / `comfyInputFile` / `color`）は上書きしない。`/object_info` は数 MB になるため、**テンプレートが実際に使っているノードの入力だけ**をコア側で抽出してフロントエンドへ渡す。

選択肢はテンプレートに保存されるため、モデルを追加したあとは「選択肢を ComfyUI から更新」で取り直す。ComfyUI に接続できない場合は空を返し、手動設定にフォールバックする。

---

## 6. ジョブの実行

### 6.1 状態

| 状態 | 意味 |
|---|---|
| **未実行** `pending` | 実行されていない、または実行待ち |
| **実行中** `running` | ComfyUI に投入済みで完了待ち（リトライ待機中を含む） |
| **実行完了** `completed` | 実行が終了した。`result` として **成功** `success` / **失敗** `failure` を持つ |
| **要確認** `unknown` | 起動時の状態復元で成否を判定できなかった（§6.6） |

```mermaid
stateDiagram-v2
    [*] --> pending : ジョブ作成
    pending --> running : POST /prompt 成功
    pending --> completed_failure : 実行前検証エラー
    running --> completed_success : status_str == "success"
    running --> completed_failure : リトライ上限到達
    running --> running : リトライ（attempt++）
    running --> pending : 利用者による中断
    running --> unknown : ツールの異常終了後に起動
    unknown --> completed_success : /history で成功を確認
    unknown --> completed_failure : /history で失敗を確認
    unknown --> pending : 利用者が「未実行に戻す」を選択
    completed_success --> pending : 再実行
    completed_failure --> pending : 再実行
```

### 6.2 実行の起動方法

- **個別実行**：単独のジョブを実行する
- **選択したジョブを実行**：「選択」状態のジョブを、リストの表示順に順次実行する
- **未実行のジョブを実行**：`pending` 状態のジョブをすべて順次実行する

いずれの場合も、実行中は「実行キュー」としてコアが順序を保持し、UI に残件数と現在実行中のジョブを表示する。

### 6.3 単一ジョブの実行シーケンス

1. パラメータ検証（§5.4）。失敗時は `validation` 失敗として確定し終了
2. `seed` 型の `random` 解決、`comfyInputFile` のアップロード
3. `template_snapshot.source` に JSON Pointer で値を適用し、**解決済みプロンプトを生成して `resolved_prompt` に保存**
4. `POST /prompt`（`client_id` を付与）
   - HTTP 400／`node_errors` 非空 → `validation` 失敗として確定し終了（リトライしない）
   - 送信失敗 → `connection` 失敗として §6.4 へ
5. `prompt_id` を保存し `state = running`、`started_at` を記録
6. WebSocket ＋ `/history` ポーリングで完了を待機（§3.3）
7. 完了時：`status_str` により成否を判定。`outputs`、`error_message`、`finished_at`、`duration_ms` を保存
8. 失敗かつリトライ可能な分類（§3.4）であれば §6.4 へ

### 6.4 リトライ

- **設定粒度**：グローバル既定 → テンプレートの `defaults.maxRetry` → ジョブ個別、の順に上書きされる。実行開始ダイアログでの一時的な上書きも可能とする
- **既定値**：`maxRetry = 2`（合計 3 回試行）
- **バックオフ**：指数バックオフ。`connection` は 5s / 15s / 45s、`runtime` は 3s / 3s / 3s（VRAM 解放を待つ程度）を既定とし、設定可能とする
- リトライ中も `state` は `running` のままとし、UI には `attempt` と次回試行までの残り時間を表示する
- リトライ上限に達した時点で `completed` / `failure` として確定し、最後の `failure_kind` と `error_message` を保持する

**リトライは入力を変えない。** 2 回目以降の試行では初回に確定した `resolved_values` を使い回す（§4.4）。`random` 指定のシードを毎回引き直すと、VRAM OOM で再試行したつもりが別の絵を作ることになり、「同じジョブの再試行」という前提が崩れるため。

一方、ジョブを未実行に戻してからの**再実行は新しい試行**として扱い、`resolved_values` を破棄して指定から解決し直す。

### 6.5 先読み投入（look-ahead）

既定は完全逐次（先読み数 `0`）＝ 1 ジョブの完了を待ってから次を投入する。ただし ComfyUI 自身がキューを持つため、完全逐次では GPU にアイドル時間が生じる。

設定 `lookahead`（`0`〜`3`、既定 `0`）により、実行中のジョブに加えて最大 N 件を先行して ComfyUI のキューに投入できる。先読み投入されたジョブも `running` 状態として扱う。

**注意**：先読みを有効にすると、先行ジョブが失敗した場合でも後続がすでにキューに入っている。「失敗時に後続の実行を中止する」設定（既定：有効）と併用し、中止時は `POST /queue` の `delete` でキューから取り消す。

### 6.6 中断・停止

仕様上必須の操作として以下を備える：

- **実行中ジョブの中断**：`POST /interrupt` を発行。当該ジョブは `pending` に戻し、`failure_kind = interrupted` を記録するが `completed` にはしない
- **連続実行の停止**：実行キューを空にする。実行中ジョブは完了まで待つ（「今のジョブを終えて停止」）か、中断する（「即座に停止」）かを選べる
- **キューからの取り消し**：先読み投入済みで未開始のジョブは `POST /queue` の `delete` で取り消す

### 6.7 単一インスタンス制約

ジョブの二重実行を防ぐため、アプリケーションは単一インスタンスのみ起動を許可する（Tauri の single-instance プラグイン）。二重起動時は既存ウィンドウをフォアグラウンドに出す。

---

## 7. 起動時の状態復元

### 7.1 復元手順

起動時、`state = running` のまま残っているジョブについて以下を実施する：

1. `prompt_id` が未記録 → 投入前に終了したとみなし `pending` に戻す
2. `GET /history/{prompt_id}` を照会
   - `status.completed == true` → `status_str` に従い `completed` / `success` または `failure` として確定
   - 履歴に存在するが未完了 → `GET /queue` を確認。`queue_running` / `queue_pending` に居れば `running` のまま監視を再開
3. 履歴にもキューにも存在しない → **`unknown`（要確認）** とする

### 7.2 `unknown` を設けた理由

ComfyUI の実行履歴（`/history`）は**インメモリであり、ComfyUI 自身を再起動すると失われる**。したがって「履歴にない」は「実行されていない」を意味しない。

これを機械的に `pending` へ戻すと、**すでに完了していたジョブを再実行し、出力ファイルを上書きする**恐れがある。そのため自動では未実行に戻さず、`unknown` 状態として以下を利用者に提示する：

- 期待される出力ファイルが存在するかのヒント表示（前回の `outputs` が記録されていれば、そのパスの存在を確認して表示）
- 「成功として確定」「未実行に戻す」「削除」の明示的な選択肢
- 一括操作（すべて未実行に戻す）も提供する

---

## 8. UI 仕様

### 8.1 画面構成

```
┌──────────────┬────────────────────────────────────────┬─────────────────┐
│ テンプレート  │ ジョブリスト（テーブル）                 │ 詳細パネル       │
│ 一覧          │ [フィルタバー] [ソート] [選択操作]       │ ・パラメータ     │
│               │ ┌────────────────────────────────────┐ │ ・実行ログ       │
│ ・新規作成    │ │☑ 状態 名前 テンプレート … 所要時間 │ │ ・出力プレビュー │
│ ・編集        │ └────────────────────────────────────┘ │ ・エラー詳細     │
├──────────────┴────────────────────────────────────────┴─────────────────┤
│ 実行バー： [個別実行] [選択実行] [未実行を実行] [停止]  残 12 件 / 実行中: job-084 │
├──────────────────────────────────────────────────────────────────────────┤
│ ステータスバー： ComfyUI 接続状態 / キュー残数 / WS 接続状態              │
└──────────────────────────────────────────────────────────────────────────┘
```

### 8.2 ジョブリストビュー

**列**：選択チェックボックス／状態バッジ／結果／名前／テンプレート名／ピン留めパラメータ（後述）／作成日時／開始日時／所要時間／試行回数

**ピン留めパラメータ**：テンプレート定義で `pinned: true` としたパラメータの値を列として表示する。ジョブ同士の違いが一目で分かるようにするため。

**フィルタ**（複合適用可）：
- 状態（未実行／実行中／実行完了／要確認）
- 結果（成功／失敗）
- テンプレート
- 名前・パラメータ値の全文検索
- 作成日時の範囲

**既定のフィルタ**：「実行完了」を非表示とする。ジョブ定義自体は明示的な削除操作がない限り保持されるが、既定ではリストに現れない。

**ソート**：任意の列で昇順／降順。既定は作成日時の降順。

**選択**：クリック／Shift+クリック／Ctrl+クリック、およびフィルタ結果の全選択。

### 8.3 ジョブ詳細パネル

- パラメータの一覧と編集（`pending` および `completed` のジョブのみ編集可。`running` 中は読み取り専用）
- 解決済みプロンプト JSON の表示（デバッグ用、折りたたみ）
- 実行ログ：試行ごとの開始・終了時刻、`failure_kind`、`error_message`
- **出力プレビュー**：`outputs` から `GET /view` でサムネイルを表示。クリックで拡大、「出力フォルダを開く」ボタンでエクスプローラを開く
- 操作：再実行／複製／削除／「最新のテンプレート定義で作り直す」

### 8.4 ジョブの複製

既存ジョブ（特に成功したもの）を複製し、一部パラメータだけを変更して新規ジョブとする操作を備える。

---

## 9. バッチ生成

1 つのテンプレートから、パラメータの組み合わせに基づいてジョブを一括生成する。手動登録の負荷を下げる、実用上もっとも効果の大きい機能と位置づける。

### 9.1 生成軸（axis）

パラメータごとに値のリストを定義し、複数軸の**直積**としてジョブを生成する。値リストのソース：

| ソース | 対象型 | 内容 |
|---|---|---|
| 手入力リスト | すべて | 改行区切りで複数値を入力 |
| 数値範囲 | `int` / `float` | `start` / `end` / `step` |
| フォルダ走査 | `filePath` / `comfyInputFile` | 指定フォルダを glob（例 `*.mp4`）で走査。サブフォルダ再帰の有無を選択可 |
| 乱数シード | `seed` | N 個のランダム値を生成 |
| 連番シード | `seed` | 基準値から N 個の連番 |

### 9.2 生成フロー

1. テンプレートと固定パラメータ値を設定
2. 生成軸を 1 つ以上追加
3. **プレビュー**：生成されるジョブ件数と、各ジョブの軸パラメータ値の一覧を確認
4. ジョブ名の命名規則を指定（例：`{template}_{index:04d}_{p-0001.basename}`）
5. 確定 → ジョブを一括登録（`pending` 状態）

生成件数が設定上限（既定 500 件）を超える場合は確認ダイアログを表示する。

---

## 10. 設定

| 設定項目 | 既定値 | 説明 |
|---|---|---|
| `comfyui.baseUrl` | `http://127.0.0.1:8188` | ComfyUI のベース URL |
| `comfyui.apiPrefix` | `auto` | `auto` / `none` / `/api` |
| `comfyui.requestTimeoutSec` | `30` | HTTP リクエストのタイムアウト |
| `polling.historyIntervalMs` | `2000` | `/history` ポーリング間隔 |
| `retry.maxRetry` | `2` | 既定のリトライ回数 |
| `retry.backoffConnection` | `[5, 15, 45]` | `connection` 失敗時のバックオフ（秒） |
| `retry.backoffRuntime` | `[3, 3, 3]` | `runtime` 失敗時のバックオフ（秒） |
| `execution.lookahead` | `0` | 先読み投入数（0〜3） |
| `execution.stopOnFailure` | `true` | 連続実行中に失敗したら後続を中止 |
| `paths.templatesDir` | `%APPDATA%/ComfyClient/templates` | テンプレート格納先 |
| `paths.normalizeSeparator` | `true` | Windows パスの `\` を `/` に正規化 |
| `batch.maxGenerate` | `500` | バッチ生成の警告しきい値 |
| `ui.hideCompletedByDefault` | `true` | 既定で実行完了ジョブを非表示 |

---

## 11. スコープ外（将来拡張の候補）

以下は本仕様の範囲外とするが、設計上その方向への拡張を妨げないようにする。

- **複数 ComfyUI サーバーへの分散実行**：接続設定を配列化し、ジョブを複数インスタンスに振り分ける。パス共有の前提（§5.3）が崩れるため、実装時にはパスの扱いを再設計する必要がある
- **CLI 版**：コアをライブラリとして切り出し、ヘッドレスでジョブを実行する
- **ジョブ間の依存関係**：あるジョブの出力を別のジョブの入力とする DAG 実行
- **条件分岐**：実行結果に応じた後続ジョブの選択
- **スケジュール実行**：指定時刻にジョブキューを開始する
