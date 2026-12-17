<div align="center">

<img src="crates/kikyo/assets/kikyo2.ico" alt="Kikyo2 Logo" width="96" height="96" />

# 桔梗（Kikyo2）

**クロスプラットフォーム対応、Rust 製の次世代日本語キーボード配列エミュレータ。**

<p>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-2024%20Edition-4F46E5?style=for-the-badge&logo=rust&logoColor=white" alt="Rust 2024" /></a>
  <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS-181C32?style=for-the-badge&logo=windows&logoColor=white" alt="Platform: Windows | macOS" />
  <img src="https://img.shields.io/badge/Engine-%C2%B5s--Precision%20Chord%20Core-6366F1?style=for-the-badge" alt="Microsecond Precision Core" />
  <img src="https://img.shields.io/badge/Formats-.kky%20%7C%20.yab%20%7C%20.bnz-059669?style=for-the-badge" alt="Supported Formats" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-0EA5E9?style=for-the-badge" alt="License: MIT" /></a>
</p>

<p>
  <a href="#特徴">特徴</a> •
  <a href="#同時打鍵判定エンジン">同時打鍵エンジン</a> •
  <a href="#同梱配列キーマップ">同梱配列</a> •
  <a href="#クイックスタート">クイックスタート</a> •
  <a href="#アーキテクチャ">アーキテクチャ</a> •
  <a href="#ビルドとテスト">ビルド &amp; テスト</a> •
  <a href="#ドキュメント">ドキュメント</a>
</p>

</div>

---

**桔梗（Kikyo2）** は、[旧 Kikyo](https://github.com/forestail/Kikyo) の配列資産と運用性を引き継ぎつつ、同時打鍵の判定コアとクロスプラットフォーム基盤を **Pure Rust** でゼロから再設計したキーボード配列エミュレータです。

物理キーの押下・離鍵をマイクロ秒精度の単調時刻で追跡し、**配列に実在する定義だけ**を候補として探索することで、高速ロールオーバーでの誤結合や意図した同時打鍵の誤分解を抑えます。

> [!NOTE]
> 現在 v0.1.3 として開発中です。Windows の Release ビルドおよび自動テスト・設定画面・常駐動作を確認済みです。macOS 版は Apple Silicon / Intel 両アーキテクチャでの静的検査まで実施しており、実機での権限・IME・配布検証を予定しています。

---

## 特徴

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>⚡ マイクロ秒精度の統一判定コア</h3>
      <ul>
        <li>単打・二打鍵・三打鍵・四打鍵以上を<strong>単一の認識経路</strong>で処理</li>
        <li><strong>固定時間 / 重なり率 / 先押し比較</strong>の3方式を配列登録ごとに選択可能</li>
        <li>UI・OS・ディスク I/O から完全分離された Pure Rust コアにより、時刻固定での決定論的リプレイに対応</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>🎛️ 配列別プロファイル（<code>.kky</code> v1 拡張）</h3>
      <ul>
        <li>判定方式・閾値・文字キー連続シフト・リピート・親指シフト設定を <code>.kky</code> に同梱可能</li>
        <li>配列切替時に配列表と打鍵設定を<strong>入力境界で一括反映</strong></li>
        <li>同じ配列ファイルを複数登録し、登録ごとの上書き設定で打鍵感を比較・切替可能</li>
      </ul>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>⌨️ 柔軟なシフト・親指・物理マップ</h3>
      <ul>
        <li>左右親指・拡張親指 1/2 の<strong>保持 / 同時打鍵 / 前置</strong>モードと単打・リピートに対応</li>
        <li>文字キー連続シフト、小指シフト、<code>[機能キー]</code> による拡張仮想キー割当</li>
        <li>JIS106 / US101 / AX およびカスタム物理マップを全体・配列別に設定可能</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>🖥️ 軽量ネイティブ常駐 × 遅延起動 UI</h3>
      <ul>
        <li>普段は通知領域 / メニューバーのみで超軽量常駐（未表示時は WebView を起動しない）</li>
        <li>設定画面は別プロセスで起動し、入力フックの処理を一切ブロックしない設計</li>
        <li>物理マップに沿った<strong>キーボードマス目エディタ</strong>とプレーンテキスト編集を切替可能</li>
      </ul>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>📊 打鍵診断 &amp; 入力統計</h3>
      <ul>
        <li><strong>打鍵診断（最大60秒）</strong>: 押下・離鍵時刻、採用キー、各候補の成立・保留・不成立理由を可視化</li>
        <li><strong>入力統計</strong>: 配列別の押下数・出力数・キーボードヒートマップを表示（任意有効化・JSON 書き出し対応）</li>
        <li>上限付きキューで非同期集計し、認識の遅延や判定結果に影響しない設計</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>🔄 旧 Kikyo からの高い互換性</h3>
      <ul>
        <li><code>.kky</code> / <code>.yab</code> / <code>.bnz</code> を UTF-8・BOM 付き UTF-8・Shift_JIS 自動判定で読み込み</li>
        <li><code>--migrate-legacy</code> で旧 <code>settings.json</code> を新 INI へ安全に移行（元ファイル非破壊）</li>
        <li><code>--migrate-statistics</code> で旧 <code>analytics.json</code> の統計履歴も引き継ぎ可能</li>
      </ul>
    </td>
  </tr>
</table>

---

## 同時打鍵判定エンジン

Kikyo2 は配列の特性や打鍵スタイルに合わせて、3つの同時打鍵判定方式を切り替えられます（アプリ既定値は **重なり率 35%**）。詳細は [doc/CHORD-TIMING.md](doc/CHORD-TIMING.md) を参照してください。

| 方式 | `timing.mode` | 判定基準 | 向いているスタイル・特徴 |
| :--- | :---: | :--- | :--- |
| **固定時間** | `fixed` | 押下差 ≤ 上限 **かつ** 全キー共通重なり ≥ 下限 | 最小重なり到達時点で離鍵を待たずに確定可能。三打鍵以上にも対称に適用しやすい |
| **重なり率** | `overlap` | 共通重なり時間 ÷ 後押し保持時間 ≥ 下限（%） | 単なるかすりを除外しやすく、旧 Kikyo からの移行基準として扱いやすい |
| **先押し比較** | `lead` | 押下差 ÷ 先押し比較区間 ≤ 上限（%） | やまぶきR の公開説明に沿うモデル。後押しを長く保持しても判定がぶれにくい |

> [!TIP]
> 「意図した同時打鍵が分解される」「高速連打が誤結合する」といった調整は、設定画面の **統計・打鍵診断** で各候補の押下差・重なり時間・不成立理由を確認しながら追い込めます。

---

## 同梱配列・キーマップ

配布物およびリポジトリの `layout/`・`map/` に、代表的な日本語配列と物理キーマップ見本を同梱しています。

| カテゴリ | 同梱ファイル | 形式 |
| :--- | :--- | :---: |
| **新下駄配列** | `新下駄配列.kky` / `新下駄配列かな.kky` / `新下駄.yab` / `sin-geta.yab` / `新下駄.bnz` | `.kky` `.yab` `.bnz` |
| **薙刀式 v17 ベスト版** | `薙刀式配列v17ベスト版(JIS横書き).kky` / `薙刀式配列v17ベスト版(JIS縦書き).kky` | `.kky` |
| **親指シフト系** | `NICOLA配列.kky` / `NICOLA.yab` / `飛鳥かな配列.kky` / `飛鳥123.bnz` | `.kky` `.yab` `.bnz` |
| **その他の配列** | `大西配列.kky` / `Tomisuke配列.kky` / `シン蜂蜜小梅配列.kky` | `.kky` |
| **物理キーマップ見本** | `map/jis106_sample.txt` / `map/us101_sample.txt`（内蔵: `JIS106` / `US101` / `AX`） | `.txt` |

---

## クイックスタート

### 動作要件

- **Windows**: Windows 10 / 11（設定画面の表示に Microsoft Edge WebView2 Runtime が必要）
- **macOS**: Apple Silicon / Intel（アクセシビリティおよび入力監視の権限が必要）

### 初回起動と配列の登録

1. `kikyo2` を起動します（初回は登録ゼロ・キー入力透過の状態で設定画面が開きます）。
2. 設定画面の **「配列定義ファイルを選ぶ」** から、同梱の `layout/` や任意の `.kky` / `.yab` / `.bnz` ファイルを選択します。
3. **「保存して適用」** をクリックすると、ただちに常駐変換へ反映されます。
4. 設定ウィンドウを閉じても通知領域（Windows）/ メニューバー（macOS）に常駐し、アイコンの右クリックメニューから配列切替・一時停止・再読み込み・終了を行えます。

> [!IMPORTANT]
> **macOS で初めて起動する場合**は、事前にターミナルから権限を要求し、「システム設定」→「プライバシーとセキュリティ」で **アクセシビリティ** と **入力監視** を許可してから再起動してください。
> ```bash
> ./Kikyo2.app/Contents/MacOS/kikyo2 --request-permissions
> ```

### 設定ファイルと CLI リファレンス

<details>
<summary><strong>📄 設定ファイル（<code>settings.ini</code>）と <code>.kky</code> 拡張書式の例を見る</strong></summary>

既定の設定ファイル保存先:
- **Windows**: `%APPDATA%\Kikyo2\settings.ini`
- **macOS**: `~/Library/Application Support/Kikyo2/settings.ini`

#### 複数配列の登録と登録別上書き（`settings.ini`）

```ini
active-layout=shingeta-fast
ime=imm
ime-access=auto
keymap=jis106
shortcut-settings=Ctrl+Alt+K
shortcut-toggle=Ctrl+Alt+P
shortcut-next=Ctrl+Alt+N
exclude-target={"app":"WindowsTerminal.exe"}

[layout.shingeta-default]
display-name=新下駄（標準）
layout=layouts/新下駄配列.kky

[layout.shingeta-fast]
display-name=新下駄（先押し比較 50%）
layout=layouts/新下駄配列.kky
override.timing.mode=lead
override.timing.lead_max_percent=50
override.character.continuous=false
```

#### 配列ファイル側への推奨設定埋め込み（`.kky` v1 拡張）

コメント行に `;@kikyo2` を記述するため、旧 Kikyo でもそのまま読み込めます。

```ini
; 薙刀式 v17 横書き

;@kikyo2 version=1
;@kikyo2 timing.mode=fixed
;@kikyo2 timing.max_skew_ms=25
;@kikyo2 timing.min_overlap_ms=5
;@kikyo2 character.continuous=true
;@kikyo2 thumb.left.key=space
;@kikyo2 thumb.left.mode=held
;@kikyo2 thumb.left.tap=native
```

設定の解決優先順位: **登録別上書き (`override.*`)** ＞ **`.kky` 内の配列別設定** ＞ **旧設定からの引き継ぎ (`legacy-default.*`)** ＞ **アプリ既定値**

</details>

<details>
<summary><strong>💻 コマンドラインオプション一覧を見る</strong></summary>

```powershell
# 常駐起動（引数省略時は既定の settings.ini を使用）
kikyo2 [settings.ini]

# 設定画面を開く
kikyo2 --settings [settings.ini]

# 実効設定と各項目の出所を JSON で確認（常駐とは独立実行）
kikyo2 --show-effective [settings.ini]

# ログイン時自動起動の管理（Windows: Run キー / macOS: LaunchAgent）
kikyo2 --login-startup enable [settings.ini]
kikyo2 --login-startup status
kikyo2 --login-startup disable

# 旧 Kikyo (settings.json) からの設定移行
kikyo2 --migrate-legacy <settings.json> <new-settings.ini>

# 旧 Kikyo (analytics.json) からの統計移行
kikyo2 --migrate-statistics <analytics.json> <settings.ini> [jis106|us101|ax|map-file]

# macOS の権限要求（アクセシビリティ・入力監視）
kikyo2 --request-permissions
```

</details>

---

## アーキテクチャ

入力遅延や欠落を防ぐため、**リアルタイム入力経路**と**管理・UI・記録経路**を明確に分離しています。

```mermaid
flowchart LR
    subgraph Input["OS 入力アダプター"]
        WIN["Windows\nLow-Level Hook"]
        MAC["macOS\nCGEventTap"]
    end

    subgraph Core["kikyo-core（Pure Rust）"]
        PARSER["配列・マップ読込\n.kky / .yab / .bnz"]
        ENGINE["統一同時打鍵判定コア\n押下ID・単調時刻 (µs)・候補探索"]
        PARSER --> ENGINE
    end

    subgraph Output["OS 出力・制御"]
        INJECT["キー / 文字列注入\n（フォーカス再確認・自己注入除外）"]
        IME["非同期 IME / 除外監視\n（ロックフリー読取）"]
    end

    subgraph Aux["別プロセス / 非同期ワーカー"]
        UI["設定・配列エディタ UI\n（tao + wry 遅延起動）"]
        TRAY["通知領域 / メニューバー"]
        STAT["統計・打鍵診断ワーカー\n（上限付き非同期キュー）"]
    end

    WIN --> ENGINE
    MAC --> ENGINE
    IME -. コンテキスト提供 .-> ENGINE
    ENGINE --> INJECT
    ENGINE -. 非同期記録 .-> STAT
    UI -. 検証済み INI 置換 .-> PARSER
    TRAY -. 切替 / 停止 / 再読込 .-> PARSER
```

### ワークスペース構成

```text
Kikyo2/
├── crates/
│   ├── kikyo-core/       # Pure Rust 同時打鍵判定コア・時間判定・旧配列パーサ（依存: encoding_rs のみ）
│   └── kikyo/            # Windows / macOS 常駐アダプター・トレイ・設定 UI (tao/wry)・統計/診断・移行 CLI
├── layout/               # 同梱配列ファイル（14配列）
├── map/                  # 物理キーマップ見本（JIS106 / US101）
├── scripts/              # リリース ZIP / macOS .app / Windows インストーラー生成スクリプト
└── doc/                  # 設計書・仕様書・移行ガイド・機能対応表
```

---

## ビルドとテスト

Rust（2024 Edition 対応ツールチェイン）が必要です。配布パッケージの作成には Python 3 を使用します。

### ビルド

```bash
# Release ビルド
cargo build -p kikyo2 --release
```

### テストと静的検査

```bash
# 全ワークスペースのテスト実行
cargo test --workspace

# 判定コアの時刻固定リプレイテスト（「にゅうりょく」「のが」、三打鍵・四打鍵、連続シフト等）
cargo test -p kikyo-core --test replay

# 配列互換テスト（同梱配列の読込・文字コード・境界条件）
cargo test -p kikyo-core --test legacy

# フォーマット・静的検査
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
```

### 配布パッケージの生成

```bash
# 現行 OS 向けのポータブル ZIP（Windows）または .app 入り ZIP（macOS）を生成
python scripts/package_release.py

# Windows インストーラーも併せて生成（Inno Setup 6 が必要）
python scripts/package_release.py --installer --iscc "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
```

生成物は `artifacts/distribution/` に出力されます。詳細は [doc/DISTRIBUTION.md](doc/DISTRIBUTION.md) を参照してください。

---

## ドキュメント

| ドキュメント | 内容 |
| :--- | :--- |
| [設計書](doc/DESIGN.md) | 設計目標、同時打鍵アルゴリズムの再検討、クロスプラットフォーム構成と UI 選定 |
| [同時打鍵判定の仕様](doc/CHORD-TIMING.md) | 固定時間・重なり率・先押し比較の数式、境界条件、連続シフトと確定順序 |
| [`.kky` の配列別設定](doc/KKY-PROFILE.md) | `;@kikyo2` 拡張構文、登録別上書き、親指・拡張仮想キー、優先順位 |
| [旧配列の互換仕様](doc/LAYOUT-COMPATIBILITY.md) | `.kky` / `.yab` / `.bnz` の読込規則、文字コード、物理キーマップ対応 |
| [OS アダプターと検証](doc/PLATFORM-INPUT.md) | Windows / macOS の起動、IME 検出、除外ルール、管理ショートカット、ログイン時起動 |
| [旧 Kikyo の設定移行](doc/SETTINGS-MIGRATION.md) | `settings.json`・`analytics.json` の移行手順と引き継ぎ項目 |
| [配布試作](doc/DISTRIBUTION.md) | ポータブル ZIP・macOS `.app`・Windows インストーラーのビルド手順 |
| [旧版との機能対応表](doc/FEATURE-PARITY.md) | 旧 Kikyo (`68d16ee`) との機能比較と最新の検証記録 |
| [実装計画](doc/IMPLEMENTATION-PLAN.md) | 開発フェーズ、進捗状況、リリース判定条件 |

---

## ライセンス

Kikyo2 は [MIT License](LICENSE) の下で公開されています（Copyright (c) 2026 forestail）。
使用しているサードパーティライブラリのライセンス情報および著作権通知は、設定画面の **「桔梗について」** から確認できます。

---

<div align="center">
  <sub>Built with Rust for comfortable Japanese chorded typing on Windows &amp; macOS.</sub>
</div>
