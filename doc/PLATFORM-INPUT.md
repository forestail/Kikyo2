# OS アダプターと検証

両 OS で、`profile=` による同梱配列の指定、または `layout=相対パス.kky` による外部配列の指定ができる。設定ファイル付きで起動した場合は常駐中も選択と配列ファイルを再読み込みし、対応する配列別設定を一括で反映する。 [配列別設定](KKY-PROFILE.md)

複数の配列や同じ配列の異なる調整を使い分ける場合は、設定ファイルに `[layout.<id>]` で登録し、`active-layout=` で選ぶ。登録ごとの `override.*` も常駐中に再読み込みする。 [登録と上書きの例](KKY-PROFILE.md#設定ファイルで登録と上書きを指定する)

旧 Kikyo の登録と共通打鍵設定は、`--migrate-legacy` で新しい起動設定に移行できる。生成後に有効・無効を変更する場合は `enabled=true` または `enabled=false` を冒頭の全体設定に指定して再起動する。 [移行コマンド](SETTINGS-MIGRATION.md)

## Windows 常駐試作

`cargo build -p kikyo2 --release` で `target/release/kikyo2.exe` を生成する。コンソールから起動し、Ctrl+C で終了する。引数に UTF-8 の設定ファイルを1つ指定できる。省略時は新下駄ローマ字と IMM 監視を使う。

```ini
profile=naginata-horizontal
ime=imm
exclude-exe=example.exe
exclude-title=プレビュー
```

- `profile` は `shingeta`、`shingeta-kana`、`naginata-horizontal`、`naginata-vertical`。設定と配列を起動時に検証してからフックを設置する。
- `ime=imm` は対象の日本語 IME が開き、プロファイルのローマ字・かな入力方式が一致した間に変換する。`ime=always` は IME 状態に関係なく選んだ面を使う試験用設定。固定方式の25 ms・5 msは比較用。
- `exclude-exe` は実行ファイル名またはフルパス、`exclude-class` はトップレベルウィンドウのクラス名、`exclude-title` はタイトルの部分一致。いずれも大小文字を区別せず、同じ設定キーを複数行書ける。どれか一つに一致すれば変換を透過する。除外設定がある場合、新しい入力先の照会が終わるまで透過し、実行ファイルを照会できない先も透過する。
- フックは注入済みイベントを再処理から外す。フォーカス先、入力ロケール、監視した IME 状態、ショートカットキーの状態が変わった場合は保留を破棄する。除外に切り替わる際も同様に保留と送信待ちの出力を破棄し、捕捉済みのキーは離鍵まで捕捉する。フォーカスは注入直前にも照合する。同じウィンドウ内でのタイトルや IME 状態の変更は監視で検知する。
- 変換中の Enter や方向キーは保留打鍵の後ろに並べ、元の押下・離鍵は捕捉する。変換を透過している間は元の操作がそのまま届く。
- 同梱名で選んだ薙刀式では Space を保持すると左親指面を使用し、他のキーを押さずに離すと Space を送る。外部の `.kky` では親指保持・単打・リピート・前置・時間判定と、`[機能キー]` で割り当てた拡張仮想キーを指定できる。親指枠以外への機能キー再割当、小指面の動的切替は今後の対応。
- 直接文字列は現時点では Unicode 注入。変換中の確定と IME 復元、TSF、フック再接続は実装待ち。除外は設定ファイルから指定でき、対象の登録や管理画面は実装待ち。

ウィンドウのタイトルは監視スレッドで取得する。同じプロセス内のウィンドウへの照会は同期メッセージになるため、終了時も監視スレッドが停止するまでそのメッセージを処理する。 [GetWindowTextW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getwindowtextw)

### Windows の通知領域

通知領域の Kikyo2 アイコンを右クリックすると、`Pause conversion`（一時停止）、停止中は `Resume conversion`（再開）が表示される。`Exit Kikyo2` で常駐を終了する。アイコンは Windows の通知領域のオーバーフローに表示される場合がある。

一時停止は起動中だけの状態で、次回起動時は設定ファイルの `enabled` が使われる。一時停止前の保留打鍵は破棄し、捕捉したキーの離鍵は処理する。メニューを開いている間もフックのスレッドは独立して動く。

設定ファイルを指定して起動した場合は、`Reload layout`（配列を再読込）が表示される。監視の次回チェックを待たず、`active-layout` と配列別の上書きを含む配列設定を検証する。エラーはコンソールに表示し、その間は現在の配列で入力を続けられる。IME 監視方式や除外条件を変更した場合は再起動する。

### Windows のログイン時起動

PowerShell から設定ファイルを指定して登録する。設定ファイルを省略すると通常起動時の既定設定を使う。

```powershell
.\kikyo2.exe --login-startup enable '.\my settings.ini'
.\kikyo2.exe --login-startup status
.\kikyo2.exe --login-startup disable
```

現在の Windows ユーザーの Run キーに、実行ファイルと設定ファイルの絶対パスを保存する。設定と配列を読み込めた場合に登録を更新する。ポータブル版を別の場所へ移動した場合は、移動先から登録し直す。状態表示には保存したコマンドが出る。Windows 側でのスタートアップ無効化は Windows の設定画面で確認できる。ログイン時も常駐試作のコンソールが表示される。 [Windows の Run キー](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys)

## macOS 常駐試作

macOS 上で `cargo build -p kikyo2 --release` を実行する。試作の起動コマンドは `./target/release/kikyo2`。初回は `./target/release/kikyo2 --request-permissions` でアクセスを要求し、「システム設定」→「プライバシーとセキュリティ」でアクセシビリティと入力監視の両方を許可してから再起動する。Ctrl+C で終了する。 [CGEventTapCreate](https://developer.apple.com/documentation/coregraphics/cgevent/tapcreate%28tap%3Aplace%3Aoptions%3Aeventsofinterest%3Acallback%3Auserinfo%3A%29?changes=la_6_5_8_2&language=objc) · [Quartz Event Services](https://developer.apple.com/documentation/coregraphics/quartz-event-services?changes=_11&language=objc)

```ini
profile=naginata-horizontal
ime=source
exclude-bundle=com.apple.Terminal
# exclude-title=プレビュー
```

- 配列名は Windows と共通。最初の試作は Apple JIS の物理キーと、文字打鍵・主要編集キーの出力に対応する。薙刀式の Space を押している間は左親指面を使い、単打では Space を送る。US キーボードの記号、仮想キー全域、旧版の機能キー再割当は検証待ち。
- 拡張親指枠を仮想キーで指定する場合、F1 や Space などの対応する非修飾キーを起点にできる。Option・Control・Command・Shift も左右別の拡張親指キーにできる。旧書式の `左Alt,拡張1` は左 Option に対応する。Event Tap の修飾キー変更イベントでは左右別フラグを使い、捕捉したキーのフラグを通過するキーボードイベントから除く。反対側の修飾キーはショートカットに使える。配列切替時は保留出力を破棄し、捕捉済み修飾キーは離鍵まで追跡する。左右フラグを伴わない修飾キー押下は透過する。両 CPU 向けの静的検査まで確認し、実機では Option の単打・保持、左右同時押下、切替をまたぐ離鍵を確認する必要がある。 Windows では自動テスト55件と左 Alt の合成打鍵による実ウィンドウ試験、Release ビルドが通過した。macOS の Release ビルドは Windows 環境に macOS SDK とリンカーがなく、両 CPU ともリンクまで進めなかった。
- `ime=source` は日本語の入力ソースを選んでいる間に有効になる。入力ソースの ID から判断し、個別 IME のローマ字入力・かな入力の設定はプロファイル選択と合わせる。`ime=always` は日本語入力ソース以外でも試せる。入力状態を取得できないときは `ime=source` で変換を透過する。
- Windows の `exclude-exe` や `exclude-class` に相当するアプリ単位の設定は `exclude-bundle`。ウィンドウ単位は `exclude-title` を使う。どれか一つに一致すれば変換を透過する。
- アプリとウィンドウを組み合わせる場合は設定ファイルの先頭側に `exclude-target={"app":"com.example.Editor","title":"プレビュー"}` と書く。両方に一致したときだけ透過する。macOS のこの設定は大小文字を区別する。Windows では `app` に実行ファイル名または絶対パスを指定し、`class` を併記できる。Windows では大小文字を区別しない。各行は独立した除外で、`title` と `class` を省くとアプリ全体が対象になる。
- アクセシビリティ API によるフォーカス照会を別スレッドに置く。最前面アプリ、イベントの宛先 PID、フォーカス情報を照合し、対象が判明した場合に捕捉する。フォーカスや入力ソースが切り替わったときは保留を破棄し、注入前にも照合する。フォーカス情報は定期取得のため、同一アプリ内の移動での誤配送防止は実機で検証する。対象 PID やフォーカス要素を取得できないアプリでは透過する。 [イベントの対象 PID](https://developer.apple.com/documentation/coregraphics/cgeventfield/eventtargetunixprocessid?language=objc) · [NSWorkspace.frontmostApplication](https://developer.apple.com/documentation/appkit/nsworkspace/frontmostapplication?changes=_6) · [AXUIElementCopyAttributeValue](https://developer.apple.com/documentation/applicationservices/1462085-axuielementcopyattributevalue?changes=_5)
- 注入イベントに識別子を付け、元の対象 PID に送る。Event Tap のタイムアウト時は保留と物理状態を初期化して再開する。OS から無効化された場合は終了する。 [CGEvent](https://developer.apple.com/documentation/coregraphics/cgevent?changes=__5)

## 検証

| 環境 | 結果 |
| --- | --- |
| Windows x64 の Release | ビルド、整形、Clippy、自動テスト26件。実際の Win32 ウィンドウから実行ファイル・クラス・タイトルを照会し、除外切替時の保留・送信待ちの破棄を確認。Apple JIS のキー変換テストも Windows 上で実行した。 |
| Windows の EDIT コントロール | `cargo test -p kikyo2 --release -- --ignored --nocapture --test-threads=1` の3件が単独実行で2回通過。新下駄の `rilyo` と改行、薙刀式横書きの `teli`・改行・Space 面の `se`・Space 単打を順番どおり受信し、タイトル除外で `ao` がそのまま入力された。今回の最初の実行では変換出力2件が空になった。合成打鍵を使い、テスト対象欄の IME は外した。物理打鍵と IME 変換は未確認。 |
| macOS Apple Silicon / Intel | Windows 上から `aarch64-apple-darwin` と `x86_64-apple-darwin` 向けに Release 設定で型検査と Clippy を実施。macOS SDK でのリンク、権限付与後のイベント取得と出力、実アプリ入力は未確認。 |

macOS 実機では、先に `ime=always` で TextEdit に新下駄の A+O と Enter、薙刀式の M+E+K と Space 単打・保持が届くことを確認する。次に `ime=source` で日本語入力と英数を切り替え、TextEdit の別ウィンドウおよび別アプリへの移動と除外を検証する。
