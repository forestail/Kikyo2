<div align="center">

<img src="crates/kikyo/assets/kikyo2.ico" alt="Kikyo2 Logo" width="92" height="92" />

# 桔梗（Kikyo2）

**クロスプラットフォーム対応　Rust製・次世代日本語キーボード配列エミュレータ**

<p>
  <img src="https://img.shields.io/badge/Version-0.1.5-4F46E5?style=for-the-badge" alt="Version 0.1.5" />
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-2024%20Edition-181C32?style=for-the-badge&logo=rust&logoColor=white" alt="Rust 2024 Edition" /></a>
  <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS-312E81?style=for-the-badge" alt="Platform: Windows | macOS" />
  <img src="https://img.shields.io/badge/Formats-.kky%20%7C%20.yab%20%7C%20.bnz-059669?style=for-the-badge" alt="Supported Formats: .kky | .yab | .bnz" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-0EA5E9?style=for-the-badge" alt="License: MIT" /></a>
</p>

<p>
  <a href="#主な特徴">主な特徴</a> &nbsp;·&nbsp;
  <a href="#同時打鍵エンジン">同時打鍵エンジン</a> &nbsp;·&nbsp;
  <a href="#設定画面と常駐操作">設定画面と常駐操作</a> &nbsp;·&nbsp;
  <a href="#同梱配列とキーマップ">同梱配列</a> &nbsp;·&nbsp;
  <a href="#クイックスタート">クイックスタート</a> &nbsp;·&nbsp;
  <a href="#アーキテクチャ">アーキテクチャ</a> &nbsp;·&nbsp;
  <a href="#ビルドとテスト">ビルドとテスト</a> &nbsp;·&nbsp;
  <a href="#ドキュメント">ドキュメント</a>
</p>

</div>

---

**桔梗（Kikyo2）** は、[旧 Kikyo](https://github.com/forestail/Kikyo) の豊富な配列資産と使い勝手を受け継ぎながら、同時打鍵の判定コアとクロスプラットフォーム基盤を **Pure Rust** でゼロから再設計したキーボード配列エミュレータです。

物理キーの押下・離鍵をマイクロ秒精度の単調時刻で追跡し、**アクティブな配列に実在する定義だけ**を候補として探索することで、新下駄配列の高速ロールオーバーにおける誤結合や意図した同時打鍵の分解を抑えます。薙刀式 v17 の三打鍵・連続シフト・Space 単打／保持、さらには四打鍵以上の定義まで、すべて単一の認識経路で一貫して処理できます。

### プラットフォーム対応状況（v0.1.5）

| OS | アーキテクチャ | 現在のステータス |
| :--- | :--- | :--- |
| **Windows** (10 / 11) | x64 | Release ビルド・自動テスト・設定画面・常駐動作・実 IME での手打ち診断とオフライン再生まで確認済み |
| **macOS** | Apple Silicon / Intel | Event Tap・メニューバー・ログイン時起動・設定画面を実装し両 CPU で静的検査済み（実機でのビルド・権限・IME・配布検証は今後実施予定） |

---

## 主な特徴

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>⚡ マイクロ秒精度の統一判定コア</h3>
      <ul>
        <li>単打・二打鍵・三打鍵・四打鍵以上を<strong>単一の認識経路</strong>で処理</li>
        <li><strong>固定時間 / 重なり率 / 先押し比較</strong>の 3 方式を配列登録ごとに切替可能</li>
        <li>UI・OS・ディスク I/O から完全に分離された Pure Rust コアで、時刻固定の決定論的リプレイに対応</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>🎛️ 配列別プロファイル（<code>.kky</code>）</h3>
      <ul>
        <li>判定方式・閾値・文字キー連続シフト・リピート・親指シフト設定を <code>.kky</code> ファイルに同梱可能</li>
        <li>配列切替時に配列表と打鍵設定を<strong>入力境界で一括反映</strong>し、読み込み失敗時は現在の配列を保全</li>
        <li>同一の配列ファイルを複数登録し、登録ごとの上書き設定で打鍵感を比較・切替可能</li>
      </ul>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>⌨️ 柔軟なシフト・親指・機能キー</h3>
      <ul>
        <li>左右親指・拡張親指 1 / 2 の<strong>保持 / 同時打鍵 / 前置</strong>モードと単打・リピートに対応</li>
        <li>文字キー連続シフト、小指シフト、<code>[機能キー]</code> による拡張仮想キー割当および <code>英</code> / <code>日</code> の直接 IME 切替</li>
        <li>JIS106 / US101 / AX およびカスタム物理キーマップを全体・配列登録ごとに指定可能</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>🖥️ 軽量ネイティブ常駐 × 遅延起動 UI</h3>
      <ul>
        <li>普段は通知領域 / メニューバーのみで超軽量常駐（未表示時は WebView を起動しない省リソース設計）</li>
        <li>設定画面は別プロセスで起動し、キーボードフックの処理を一切ブロックしない構成</li>
        <li>物理キーマップに沿った<strong>キーボードマス目エディタ</strong>（特殊キー挿入パレット付き）とプレーンテキスト編集を切替可能</li>
      </ul>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>📊 打鍵診断 &amp; 入力統計</h3>
      <ul>
        <li><strong>打鍵診断（最大 60 秒）</strong>: 押下・離鍵時刻、採用キー、候補の成立・保留・不成立理由を可視化。ウィンドウタイトルや絶対パスを含めずに実効配列表付き JSON を保存し、CLI で再生可能</li>
        <li><strong>入力統計</strong>: 文字・数字を対象とした押下数・出力予定数・効率化率と、9 グループ切替対応のキーボードヒートマップを表示（任意有効化・JSON 書き出し対応）</li>
        <li>上限付き非同期キューで集計・記録するため、判定遅延や認識結果に影響しない設計</li>
      </ul>
    </td>
    <td width="50%" valign="top">
      <h3>🔄 旧 Kikyo からの安全な移行と互換性</h3>
      <ul>
        <li><code>.kky</code> / <code>.yab</code> / <code>.bnz</code> を UTF-8・UTF-16（BOM 付き）・Shift_JIS 自動判定で読み込み、保存時も可能な限り元の文字コードを保持</li>
        <li><code>--migrate-legacy</code> / <code>--migrate-statistics</code> で旧 <code>settings.json</code> や <code>analytics.json</code> を非破壊で移行</li>
        <li>旧 Kikyo 起動中の競合を自動検知して安全に終了するガード機能を内蔵</li>
      </ul>
    </td>
  </tr>
</table>

---

## 同時打鍵エンジン

配列の特性やご自身の打鍵スタイルに合わせて、3 つの同時打鍵判定方式を登録ごとに選択できます。アプリ既定値は **先押し比較（押下差の割合の上限 50%）** です（固定時間を選択して未指定の場合は、押下差の上限 45 ms・最小の重なり 12 ms が初期入力されます）。数式や境界条件の詳細は [doc/CHORD-TIMING.md](doc/CHORD-TIMING.md) をご覧ください。

| 方式 | `timing.mode` | 成立条件 | 特徴と向いているスタイル |
| :--- | :---: | :--- | :--- |
| **固定時間** | `fixed` | `押下差 ≤ 上限` **かつ** `共通重なり ≥ 下限` | 最小重なりに到達した時点で離鍵を待たずに確定可能。三打鍵以上にも対称に適用しやすい |
| **重なり率** | `overlap` | `共通重なり ÷ 後押し保持時間 ≥ 下限 (%)` | 一瞬のかすりを除外しやすく、旧 Kikyo からの移行基準として扱いやすい |
| **先押し比較** | `lead` | `押下差 ÷ 先押し比較区間 ≤ 上限 (%)` | やまぶきR の公開説明に沿ったモデル。後押しを長めに保持しても判定がぶれにくい |

> [!TIP]
> 設定画面の **「同時打鍵」** ページでは、重なり率・先押し比較の 0–100% スライダーと連動して、キー A・B の押下区間としきい値位置が **リアルタイム SVG タイムライン図解** で視覚化されます。意図した和音の分解や高速連打の誤結合を調整したいときは、**「統計・打鍵診断」** の判定理由ログと合わせて追い込めます。

---

## 設定画面と常駐操作

普段はタスクバーの通知領域（Windows）またはメニューバー（macOS）に静かに常駐し、アイコンの見た目から変換状態を一目で確認できます。

| アイコン | 状態 | 主な操作 |
| :---: | :--- | :--- |
| <img src="crates/kikyo/assets/kikyo2.ico" alt="変換有効" width="24" height="24" /> | **変換有効** | Windows は左クリック（またはアプリの再起動）で設定画面を前面表示。右クリックメニューから登録済み配列の切替・一時停止・配列再読み込み・終了を実行できます |
| <img src="crates/kikyo/assets/kikyo2-disabled.ico" alt="一時停止中" width="24" height="24" /> | **一時停止中** | 通常のキー入力をそのまま透過します。メニューや管理ショートカットから即座に変換を再開できます |

### 設定画面の構成

| セクション | ページ | できること |
| :--- | :--- | :--- |
| **配列と打鍵** | **配列** | 定義ファイルの追加・新規作成・複製・削除、物理キーマップ選択、キーボードマス目／プレーンテキストでの配列表・シフト面・`[機能キー]` 編集 |
| | **同時打鍵** | 判定方式・閾値の調整（スライダー＆リアルタイム SVG 図解付き）、定義ファイルへの書き戻し・追従切替 |
| | **連続シフト・反復** | 文字キー連続シフト・リピート設定、左右および拡張親指 1 / 2 の動作モード・単打出力・反復設定 |
| **動作環境** | **起動・IME** | 起動時の有効状態、IME 検出方式（Windows: 自動 / TSF 互換 / IMM / 常に変換、macOS: 入力ソース / 常に変換）、管理ショートカットと配列ヘルプの個別割当、ログイン時自動起動 |
| | **除外設定** | アプリ／ウィンドウ単位の除外条件の追加・編集・有効切替・削除、「3 秒後の前面アプリを取得」による簡単登録 |
| **分析と管理** | **統計・打鍵診断** | 配列別の効率化率・キーボードヒートマップ（9 グループ色付け切替）、最大 60 秒間の打鍵診断・判定理由確認・診断レポート JSON 保存 |
| | **詳細設定 (INI)** | 設定ファイル全体の直接確認・編集 |
| **情報** | **桔梗について** | バージョン・実行環境・MIT ライセンス全文・サードパーティライセンス通知の確認 |

> [!NOTE]
> 管理ショートカット（設定を開く・一時停止／再開・次の配列へ）は、変換が一時停止中や除外アプリ上であっても動作します。また、単一起動ロックにより多重起動を防ぎつつ、旧 Kikyo が起動中の場合は競合を避けるため警告を表示して終了します。

### 配列ヘルプ（Windows・macOS）

「動作環境」→「起動・IME」で「配列ヘルプを使う」をオンにして、Ctrl・Alt・Win のいずれかを含むホットキー（macOS では Control・Option・Command）を設定します。同じ画面で、表示位置をカーソルの上・下・右・左から選び、結果の表示時間をミリ秒で指定できます。初期値は「カーソルの上」と 2200 ミリ秒です。表示位置と表示時間は保存すると次の検索から反映されます。ホットキーも保存すると反映されます。Windows で別のアプリが新しいキーを使用している場合は、通知を表示し、以前の割り当てを使い続けます。

オフにすると逆引き表を作成せず、配列ヘルプのホットキーも解除します。表示位置・表示時間・ホットキーの設定値は、次にオンにしたときに再利用します。すでにホットキーを割り当てている場合は、明示的にオフにするまでオンとして扱います。

入力中にホットキーを押し、調べたいかなをローマ字で打ちます。新下駄配列で `do` と打つと、入力カーソルの近くに **ど → S + I** と表示されます。`+` は同時押し、打鍵間の `→` は順押しを表します。検索中は Backspace で修正、Enter で確定、Esc で閉じられます。入力カーソルの位置を取得できないアプリでは、入力先のウィンドウ内にあるマウスポインターの近くに表示します。Windows ではポインターがウィンドウ外にあれば、ウィンドウの端に表示します。macOS では、アクセシビリティ経由で入力カーソルの位置を取得できないときは、マウスポインター付近に表示します。

検索対象は、選択中の配列の一つの割り当てで入力できるかなです。検索に使ったローマ字は編集中の文書に入らず、結果が出たらすぐに通常の入力に戻ります。

---

## 同梱配列とキーマップ

配布パッケージの `layout/` には、打ち方で分類した以下の配列定義 12 ファイルを同梱しています。

| 分類 | 同梱ファイル | 打ち方の特徴 | 作者・開発元と配列の解説 |
| :--- | :--- | :--- | :--- |
| **文字キー同時打鍵** | `新下駄配列.kky`<br>`新下駄配列かな.kky`<br>`薙刀式配列v17ベスト版(JIS横書き).kky`<br>`薙刀式配列v17ベスト版(JIS縦書き).kky` | 単打と同時押しを使い分ける。新下駄は文字キーの2打鍵、薙刀式は Space を使うシフトや3打鍵も使う。 | 山原コウ（kouy）氏の[新下駄配列の配列図と解説](https://kouy.exblog.jp/13627994/)<br>大岡俊彦氏の[薙刀式 v17 ベスト版と公式マニュアル](https://oookaworks.seesaa.net/article/519707171.html) |
| **行段式の同時打鍵** | `かわせみ配列.kky`<br>`かわせみ配列+.kky` | 左手で五十音の行、右手で段を指定して同時に押す。 | ましゅー（semialt）氏の[かわせみ配列の配列図と打ち方](https://github.com/semialt/kawasemi) |
| **親指シフト** | `NICOLA配列.kky`<br>`飛鳥かな配列.kky`<br>`シン蜂蜜小梅配列.kky` | 文字キーの単打、左親指との同時押し、右親指との同時押しを使い分ける。 | NICOLAは富士通の親指シフトをもとに日本語入力コンソーシアムが規格化。[富士通の親指シフト解説](https://fujitsu-pc.jp.fujitsu.com/platform/pc/product/peripheral/oshift/)<br>Ray氏の[飛鳥カナ配列の配列図と解説](https://ameblo.jp/asuka-layout/entry-10589277915.html)<br>141F氏の[シン蜂蜜小梅配列の取扱説明書](https://61degc.seesaa.net/article/484262020.html) |
| **順次打鍵（前置・後置シフト）** | `新月配列.kky` | かなの前にシフトキーを打って別の面を選び、かなの後に濁点キーを打って濁音・半濁音・小書きを入力する。 | Tsuyoshi Nagamine氏の[新月配列の配列図と解説](https://shingetsu-layout.com/) |
| **ローマ字入力向けの英字配列** | `大西配列.kky`<br>`Tomisuke配列.kky` | 母音と子音のキーを左右に分け、ローマ字を順に打つ。 | 大西拓磨氏の[大西配列の配列図と解説](https://o24.works/layout/)<br>とみすけ氏の[Tomisuke配列の配列図と解説](https://tomisuke.com/tomisuke-keyboard-layout/) |

物理キーマップ見本は `map/jis106_sample.txt` と `map/us101_sample.txt` の2種類を同梱しています。アプリには `JIS106`、`US101`、`AX` の物理キーマップが内蔵されています。

---

## クイックスタート

### 動作要件

- **Windows**: Windows 10 / 11（設定画面の表示に Microsoft Edge WebView2 Runtime が必要）
- **macOS**: Apple Silicon / Intel（アクセシビリティおよび入力監視の権限が必要）

### はじめかた

1. `kikyo2` を起動します。初回は配列未登録（キー入力透過）の状態で設定画面が開きます。
2. 設定画面の **「配列定義ファイルを選ぶ」** から、配布物の `layout/`（macOS は `Kikyo2.app/Contents/Resources/layout`）や任意のフォルダにある `.kky` / `.yab` / `.bnz` ファイルを選択します。
3. **「保存して適用」** を押すと、すぐに常駐変換へ反映されます。
4. 設定画面を閉じても通知領域 / メニューバーに常駐し、配列切替・一時停止・再読み込み・終了をいつでも行えます。

> [!IMPORTANT]
> **macOS で初めて起動する場合**は、先にターミナルから権限を要求し、「システム設定」→「プライバシーとセキュリティ」で **アクセシビリティ** と **入力監視** を許可してからアプリを再起動してください。
> ```bash
> ./Kikyo2.app/Contents/MacOS/kikyo2 --request-permissions
> ```

### 設定ファイルと CLI リファレンス

<details>
<summary><strong>📄 設定ファイル（<code>settings.ini</code>）と <code>.kky</code> の桔梗設定の例を見る</strong></summary>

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

#### 配列ファイル側への推奨設定埋め込み（`.kky`）

`[桔梗設定]` セクションに設定を記述します。設定画面から書き込むと、配列表と空行を1行挟んでファイル末尾に保存されます。

```ini
; 薙刀式 v17 横書き

[桔梗設定]
timing.mode=fixed
timing.max_skew_ms=25
timing.min_overlap_ms=5
character.continuous=true
thumb.left.key=space
thumb.left.mode=held
thumb.left.tap=native
```

設定の解決優先順位: **登録別上書き (`override.*`)** ＞ **`.kky` 内の配列別設定** ＞ **旧設定からの引き継ぎ (`legacy-default.*`)** ＞ **アプリ既定値**

</details>

<details>
<summary><strong>💻 コマンドラインオプション一覧を見る</strong></summary>

> Windows 版は GUI サブシステムでビルドされているため、PowerShell で標準出力を受け取る場合は `.\kikyo2.exe --help | Out-String` のようにパイプを通してください。

```powershell
# 常駐起動（引数省略時は既定の settings.ini を使用）
kikyo2 [settings.ini]

# 設定画面を開く
kikyo2 --settings [settings.ini]

# 実効設定と各項目の出所を JSON で確認（常駐とは独立実行）
kikyo2 --show-effective [settings.ini]

# 保存した打鍵診断レポート JSON を判定コアでオフライン再生・検証
kikyo2 --replay-diagnostic <report.json>

# ログイン時自動起動の管理（Windows: Run キー / macOS: LaunchAgent）
kikyo2 --login-startup enable [settings.ini]
kikyo2 --login-startup status
kikyo2 --login-startup disable

# 旧 Kikyo (settings.json) からの設定移行（元ファイル非破壊）
kikyo2 --migrate-legacy <settings.json> <new-settings.ini>

# 旧 Kikyo (analytics.json) からの統計移行（元ファイル非破壊）
kikyo2 --migrate-statistics <analytics.json> <settings.ini> [jis106|us101|ax|map-file]

# macOS の権限要求（アクセシビリティ・入力監視）
kikyo2 --request-permissions

# バージョン・ヘルプ表示
kikyo2 --version
kikyo2 --help
```

</details>

---

## アーキテクチャ

入力遅延や文字の取りこぼしを防ぐため、**リアルタイム入力経路**と**設定 UI・統計・診断の非同期経路**を明確に分離しています。

```mermaid
flowchart LR
    subgraph Input["OS 入力アダプター"]
        WIN["Windows<br/>Low-Level Hook"]
        MAC["macOS<br/>CGEventTap"]
    end

    subgraph Core["kikyo-core（Pure Rust）"]
        PARSER["配列・マップ読込<br/>.kky / .yab / .bnz"]
        ENGINE["統一同時打鍵判定コア<br/>押下 ID・単調時刻 (µs)・候補探索"]
        PARSER --> ENGINE
    end

    subgraph Output["OS 出力・コンテキスト監視"]
        INJECT["キー / 文字列注入<br/>フォーカス再確認・自己注入除外"]
        IME["非同期 IME / 除外監視<br/>ロックフリー読取"]
    end

    subgraph Aux["別プロセス / 非同期ワーカー"]
        UI["設定・配列エディタ UI<br/>tao + wry 遅延起動"]
        TRAY["通知領域 / メニューバー<br/>有効・一時停止アイコン切替"]
        STAT["統計・打鍵診断ワーカー<br/>上限付き非同期キュー"]
    end

    WIN --> ENGINE
    MAC --> ENGINE
    IME -. コンテキスト提供 .-> ENGINE
    ENGINE --> INJECT
    ENGINE -. 非同期記録 .-> STAT
    UI -. 検証済み INI 置換 .-> PARSER
    TRAY -. 切替 / 停止 / 再読込 .-> PARSER

    style Core fill:transparent,stroke:#6366f1,stroke-width:2px
    style Input fill:transparent,stroke:#64748b,stroke-width:1.5px,stroke-dasharray:4 3
    style Output fill:transparent,stroke:#10b981,stroke-width:1.5px
    style Aux fill:transparent,stroke:#8b5cf6,stroke-width:1.5px,stroke-dasharray:4 3
    style ENGINE fill:#4f46e5,stroke:#4338ca,color:#ffffff
```

### ワークスペース構成

```text
Kikyo2/
├── crates/
│   ├── kikyo-core/       # Pure Rust 同時打鍵判定コア・時間判定・旧配列パーサ（依存: encoding_rs / serde のみ）
│   └── kikyo/            # Windows / macOS 常駐アダプター・トレイ・設定 UI (tao/wry)・統計/診断・移行 CLI
├── layout/               # 配列定義ファイル（配布物には 12 ファイルを同梱）
├── map/                  # 物理キーマップ見本（JIS106 / US101）
├── scripts/              # ポータブル ZIP・macOS .app・Windows インストーラー生成スクリプト
└── doc/                  # 設計書・同時打鍵仕様・配列互換仕様・移行ガイド・機能対応表
```

---

## ビルドとテスト

ビルドには Rust（2024 Edition 対応ツールチェイン）が必要です。配布パッケージの作成には Python 3 を使用します。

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
cargo clippy --workspace --all-targets -- -D warnings
```

### 配布パッケージの作成

```bash
# 実行中 OS 向けのポータブル ZIP（Windows）または .app 入り ZIP（macOS）を作成
python scripts/package_release.py

# Windows 用インストーラーも併せて作成（管理者権限不要・Inno Setup 6 が必要）
python scripts/package_release.py --installer --iscc "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
```

生成物は `artifacts/distribution/` に出力されます。詳細は [doc/DISTRIBUTION.md](doc/DISTRIBUTION.md) を参照してください。

---

## ドキュメント

| ドキュメント | 内容 |
| :--- | :--- |
| [設計書](doc/DESIGN.md) | 設計目標、同時打鍵アルゴリズムの再検討、クロスプラットフォーム構成と UI 選定 |
| [同時打鍵判定の仕様](doc/CHORD-TIMING.md) | 固定時間・重なり率・先押し比較の数式、境界条件、連続シフトと確定順序 |
| [`.kky` の配列別設定](doc/KKY-PROFILE.md) | `[桔梗設定]` の書式、登録別上書き、親指・拡張仮想キー、IME 切替、優先順位 |
| [旧配列の互換仕様](doc/LAYOUT-COMPATIBILITY.md) | `.kky` / `.yab` / `.bnz` の読込規則、文字コード、物理キーマップ対応 |
| [OS アダプターと検証](doc/PLATFORM-INPUT.md) | Windows / macOS の起動、IME 検出、除外ルール、管理ショートカット、ログイン時起動、診断レポート再生 |
| [旧 Kikyo の設定移行](doc/SETTINGS-MIGRATION.md) | `settings.json`・`analytics.json` の移行手順と引き継ぎ項目 |
| [配布試作](doc/DISTRIBUTION.md) | ポータブル ZIP・macOS `.app`・Windows インストーラーのビルド手順 |
| [旧版との機能対応表](doc/FEATURE-PARITY.md) | 旧 Kikyo (`68d16ee`) との機能比較と最新の検証記録 |
| [実装計画](doc/IMPLEMENTATION-PLAN.md) | 開発フェーズ、進捗状況、リリース判定条件 |

---

## ライセンス

Kikyo2 は [MIT License](LICENSE) の下で公開されています（Copyright (c) 2026 forestail）。
使用しているサードパーティライブラリのライセンス情報および著作権通知は、設定画面の **「桔梗について」** からいつでも確認できます。

---

<div align="center">
  <sub><strong>桔梗（Kikyo2）</strong> — <strong>K</strong>eyboard <strong>I</strong>nput <strong>K</strong>eeps <strong>Y</strong>ou <strong>o</strong>n the Beat</sub>
</div>
