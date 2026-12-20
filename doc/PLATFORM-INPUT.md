# OS アダプターと検証

両 OS で、`profile=` による同梱配列の指定、または `layout=相対パス.kky` による外部配列の指定ができる。設定ファイル付きで起動した場合は常駐中も選択と配列ファイルを再読み込みし、対応する配列別設定を一括で反映する。 [配列別設定](KKY-PROFILE.md)

複数の配列や同じ配列の異なる調整を使い分ける場合は、設定ファイルに `[layout.<id>]` で登録し、`active-layout=` で選ぶ。登録ごとの `override.*` も常駐中に再読み込みする。 [登録と上書きの例](KKY-PROFILE.md#設定ファイルで登録と上書きを指定する)

旧 Kikyo の登録と共通打鍵設定は、`--migrate-legacy` で新しい起動設定に移行できる。生成後に有効・無効を変更する場合は `enabled=true` または `enabled=false` を冒頭の全体設定に指定して再起動する。 [移行コマンド](SETTINGS-MIGRATION.md)

## 設定を開く

Windows は通知領域の桔梗を左クリック、macOS はメニューバーの桔梗から「設定を開く…」を選ぶ。Windows は再度 EXE を起動しても開ける。× で設定だけを閉じる。常駐を終えるときは「Kikyo2 を終了」を使う。終了前に編集中の設定を保存すること。

- 引数を省略した場合の設定先は Windows の `%APPDATA%\Kikyo2\settings.ini`、macOS の `~/Library/Application Support/Kikyo2/settings.ini`。引数に INI を指定した場合はそのファイルを使う。`--settings [INI]` は設定だけを開く。
- 「配列」で登録を選ぶ。別の調整を試すときは名前を付けて追加し、コピーした登録を編集する。直接指定の INI で登録別設定を使うと元の配列は `default` として登録される。
- 「同時打鍵」「シフトキー」で値と出所を確認できる。「この設定を調整」で編集を始め、「配列の初期値に戻す」など戻り先の名前を表示したボタンで登録別の調整値を解除できる。「保存して適用」で検証し、常駐中は配列監視で反映する。トレイで配列を切り替えた後は「再読込」で最新の登録を表示する。再読込すると未保存の変更は失われる。
- 「詳細設定」で親指キーや除外を含む INI 全体を編集できる。「変換するタイミング」は保存後に反映する。「起動時の変換」と除外は次回起動で反映する。Windows 自動起動の登録・解除はその場で行う。

## 初回起動と配列の登録

- INI が空か配列指定がない場合は、登録ゼロの状態で起動し、通常のキー入力をそのまま通す。INI が存在しない場合も同じ状態から始める。配列が使えない状態で起動すると設定画面が開き、登録ゼロの場合は「配列定義ファイルを選ぶ」を表示する。
- 「配列定義ファイルを選ぶ」から、配布物の `layout` や任意のフォルダーにある `.kky` を選んで登録できる。定義を追加して「保存して適用」を押すと検証し、選択した配列を常駐中に適用する。
- 最後の登録を削除して保存すると通常のキー入力に戻る。再起動後も登録ゼロを維持し、設定画面から追加できる。
- 登録済みのファイルが見つからないときは、その登録に元のパスを残し、設定画面から定義ファイルを選び直せる。
- 以前のバージョンが初期登録した4件も、INI に保存済みの登録として引き継ぐ。不要な登録は配列一覧から削除できる。
- macOS では必要な権限を付与する前でも配列を登録できる。変換を使うにはアクセシビリティと入力監視を許可してからアプリを再起動する。

## Windows 常駐試作

`cargo build -p kikyo2 --release` で `target/release/kikyo2.exe` を生成する。コンソールから起動し、Ctrl+C で終了する。引数に UTF-8 の設定ファイルを1つ指定できる。IME 監視の既定値は IMM。

Windows の出力処理は、確定出力のキューと `SendInput` 用バッファの容量をイベントループ内で再利用する。キューを交換してから出力を処理することで、送信中もフックから新しい出力を積める。送信順、IME 操作の前でのバッチ確定、送信直前のフォーカス確認は従来どおり。新下駄・薙刀式の固定再生は通過した。対話フック試験はテストウィンドウの前面化またはアクセス制限で完了せず、実機入力の遅延差は未測定。

```ini
profile=naginata-horizontal
ime=imm
exclude-exe=example.exe
exclude-title=プレビュー
```

- `profile` は `shingeta`、`shingeta-kana`、`naginata-horizontal`、`naginata-vertical`、`shingetsu`。設定と配列を起動時に検証してからフックを設置する。新月配列の組み込み登録は既定で US101 を使う。[前置・後置シフト](SHINGETSU-SHIFTS.md)
- `ime=imm`（日本語入力時のみ）は、フォーカス先の日本語 IME が開き、ひらがな・カタカナ入力のときに変換する。フォーカス先と前面ウィンドウから IMM の状態を取得し、IME ウィンドウへの問い合わせも使う。IME が開いていて変換モードを取得できない場合は、日本語入力として扱う。IME が開いていることを確認できない場合や、英数字モードの場合はキーを透過する。
- 「起動・IME」の「IMEへのアクセス方法」は、`ime-access=auto`（入力欄、次に前面ウィンドウ）、`ime-access=tsf`（入力欄から取得）、`ime-access=imm`（前面ウィンドウから取得）、`ime=always`（IME 状態を無視）を選べる。旧 Kikyo の TSF 選択肢も実装は IMM API を使っていたため、画面では「TSF 互換」と表示する。既存の `ime=imm` で取得方式を指定していない設定は自動を使う。保存時に常駐側へ反映する。
- IME によってはローマ字入力でもローマ字フラグを返さない。ローマ字／かなの出力方式は選択中の定義で決めるため、IME 側の入力方式も定義に合わせる。設定ファイルの書き換えは不要。`ime=always`（常に変換）は IME 状態に関係なく選んだ定義を使う。固定方式の25 ms・5 msは比較用。
- `exclude-exe` は実行ファイル名またはフルパス、`exclude-class` はトップレベルウィンドウのクラス名、`exclude-title` はタイトルの部分一致。いずれも大小文字を区別せず、同じ設定キーを複数行書ける。どれか一つに一致すれば変換を透過する。除外設定がある場合、新しい入力先の照会が終わるまで透過し、実行ファイルを照会できない先も透過する。
- フックは注入済みイベントを再処理から外す。フォーカス先、入力ロケール、監視した IME 状態、ショートカットキーの状態が変わった場合は保留を破棄する。除外に切り替わる際も同様に保留と送信待ちの出力を破棄し、捕捉済みのキーは離鍵まで捕捉する。フォーカスは注入直前にも照合する。同じウィンドウ内でのタイトルや IME 状態の変更は監視で検知する。
- Windows では Enter・Backspace・Delete・カーソルキーの押下時に保留打鍵を確定する。先行出力がなければ、元の押下・OS リピート・離鍵がそのまま届く。先行出力がキューまたは Windows のフック通過待ちにある場合は、最初の操作を一回分だけ後ろに並べる。送信待ちの間のリピートは破棄し、送信が済んでからのリピートと離鍵は元のイベントを通す。
- 同梱名で選んだ薙刀式では Space を保持すると左親指面を使用し、他のキーを押さずに離すと Space を送る。外部の `.kky` では親指保持・単打・リピート・前置・時間判定と、`[機能キー]` で割り当てた拡張仮想キーを指定できる。機能キーの置換先に `英`（IME オフ）と `日`（IME オン）を指定できる。その他の親指枠以外への再割当と、小指面の動的切替は今後の対応。
- 直接文字列は現時点では Unicode 注入。変換中の確定と IME 復元、TSF、フック再接続は実装待ち。除外は設定ファイルから指定でき、対象の登録や管理画面は実装待ち。

ウィンドウのタイトルは監視スレッドで取得する。同じプロセス内のウィンドウへの照会は同期メッセージになるため、終了時も監視スレッドが停止するまでそのメッセージを処理する。 [GetWindowTextW](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getwindowtextw)

- Windows では、小指 Shift 面で配列の出力が Windows の物理 Shift＋英字と一致し、先行する入力や送信を待っていなければ、元のキーイベントを透過する。未割当の Space も出力順序を保てる場合は透過する。これにより他のキーボードフックが Shift の間の英字や Space を元の打鍵として受け取れる。Shift 単独の押下・離鍵も透過する。
- 日本語 IME の入力ロケールハンドルで `VkKeyScanExW` がキー対応を返せない場合も、小指面の出力が物理 Shift＋英字の仮想キーと一致する場合は透過する。新下駄・IME オン・固定時間判定の状態を与えた Windows アダプターのテストで、左右それぞれの Shift で `JAPAN AI` の押下・離鍵が透過し、合成出力が残らないことを確認した。Clibor との併用は未確認。
- 同じ入力欄で IME 判定が無効から有効に戻ると、保持中の物理 Shift を小指面の認識に引き継ぐ。引き継ぎは認識器の内部で行う。Microsoft IME で採取した打鍵診断と同じ順序で、最初の Shift＋J の後に IME 判定を無効にし、Space 後の Shift を押したまま有効に戻すと、A の押下・離鍵が透過し、合成出力が発生しないことを Windows アダプターのテストで確認した。

### Windows の通知領域

通知領域のアイコンは変換の有効・一時停止状態に応じて切り替わる（有効時は紫の桔梗アイコン、一時停止中はグレースケール＋一時停止バッジ付きアイコンと `Kikyo2 ・ 一時停止中` のツールチップ）。通知領域の Kikyo2 アイコンを右クリックすると、`変換を一時停止`（一時停止）、停止中は `変換を再開`（再開）が表示される。`Kikyo2 を終了` で常駐を終了する。アイコンは Windows の通知領域のオーバーフローに表示される場合がある。

一時停止は起動中だけの状態で、次回起動時は設定ファイルの `enabled` が使われる。一時停止前の保留打鍵は破棄し、捕捉したキーの離鍵は処理する。メニューを開いている間もフックのスレッドは独立して動く。

設定ファイルを指定して起動した場合は、`配列を再読み込み`（配列を再読込）が表示される。監視の次回チェックを待たず、`active-layout` と配列別の上書きを含む配列設定を検証する。エラーはコンソールに表示し、その間は現在の配列で入力を続けられる。除外条件を変更した場合は再起動する。

桔梗アイコンの右クリックメニューには登録済み配列が設定ファイル順に表示され、一覧の前後に区切り線が入る。使用中の配列にはチェックが付く。設定画面を開いている場合は、適用された配列名が左下に反映される。編集中の設定項目や未保存の変更はそのまま残る。表示名が空欄なら定義ファイル名または内蔵配列名を使い、同名の登録には登録 ID を添える。選んだ配列と個別設定を検証し、成功した場合は `active-layout` の値を保存する。再起動時もその配列を使う。配列の欠損や保存エラーはコンソールに表示し、現在の配列で入力を続けられる。

### Windows のログイン時起動

PowerShell から設定ファイルを指定して登録する。設定ファイルを省略すると通常起動時の既定設定を使う。

```powershell
.\kikyo2.exe --login-startup enable '.\my settings.ini'
.\kikyo2.exe --login-startup status
.\kikyo2.exe --login-startup disable
```

現在の Windows ユーザーの Run キーに、実行ファイルと設定ファイルの絶対パスを保存する。設定と配列を読み込めた場合に登録を更新する。ポータブル版を別の場所へ移動した場合は、移動先から登録し直す。状態表示には保存したコマンドが出る。Windows 側でのスタートアップ無効化は Windows の設定画面で確認できる。単独起動時はコンソールを切り離す。 [Windows の Run キー](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys)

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

## 配列切替キーと除外の編集

「起動・IME」の「管理ショートカット」で、設定表示・一時停止／再開・次の配列への切替を個別に割り当てる。「キーを押して設定」でキーの組み合わせを入力するか、欄へ直接入力する。空欄では無効。保存して常駐を再起動すると適用される。「次の配列へ」のショートカットは設定ファイル順に切り替え、最後の次は先頭に戻る。除外中や変換が停止しているときも使える。

INI ではグローバル部分の `shortcut-settings`、`shortcut-toggle`、`shortcut-next` に指定する。例は `shortcut-settings=Ctrl+Alt+K`。修飾キーは Ctrl／Control、Alt／Option、Shift、Win／Command／Meta。最後に文字・数字・Fキー・矢印キーなどのキーを指定する。文字を `KeyK` のように指定することもできる。同じ組み合わせの重複は保存できない。従来の `shortcut-next=true` は Ctrl+Alt+F11（macOS は Control+Option+F11）として扱う。

Windows の管理ショートカットでは `Pause`、`ScrollLock`、`CapsLock`、`NumLock`、`PrintScreen` も指定できる。たとえば `shortcut-toggle=ScrollLock` を指定すると、Scroll Lock キー単独で変換を一時停止・再開できる。

Windows では OS へ登録するため、F12 や他アプリ・OS が予約した組み合わせは利用できない。登録できなかった操作名は常駐の標準エラーに表示する。macOS では Event Tap で捕捉する。両 OS とも長押しによる連続実行を抑止する。

「除外」でルールを追加・編集する。有効チェックを外したルールは INI にコメントとして保存される。対象を取得する場合は「3秒後の前面アプリを取得」を押し、対象のウィンドウに移動する。取得後にタイトルやクラスを空にするとアプリ全体を除外できる。除外ルールを保存したら常駐を再起動する。

## macOS のログイン時起動

設定画面の「起動・IME」から登録するか、アプリ内の実行ファイルで `--login-startup enable [settings-file]` を実行する。登録はユーザーの `~/Library/LaunchAgents/app.kikyo2.input.login.plist` に保存され、次回のグラフィカルログインで適用される。 `--login-startup status` で登録を確認し、`--login-startup disable` で解除できる。アプリの配置場所を移したら新しい場所から再登録する。アクセシビリティと入力監視は別途許可する。

## 統計と打鍵診断

「統計・打鍵診断」で集計を開始する。登録が同じ定義名を持つと同じ集計を使う。物理の初回押下と出力予定のキーを集計し、直接文字列は文字単位で数える。変換停止や除外中の入力は統計に含めない。表示を更新して配列で絞り込める。書き出しに使う JSON は設定 INI の横に作成される。

「60秒間記録する」を押し、「記録中」が表示されたら、再現用の文章を入力する。「診断を停止」で確定し、「診断レポートを保存」から JSON を保存できる。「期待した結果」「実際の結果」「再現手順」は任意。入力した内容は打鍵列から推測できるため、共有前に保存した JSON を確認する。実効の配列表も含まれる。

画面の打鍵ログは最新512件を表示し、「候補の判定理由を表示」で候補の待機・成立・不成立を確認できる。レポートには先頭8,192イベントまでと、省略・欠落の件数が入る。識別可能なアプリ名やウィンドウタイトルは記録しない。直近の確定レポートは設定 INI の隣の `*.diagnostic.json` に残り、次の診断開始時に置き換わる。ログの表示用 `*.keystrokes.json` は常駐終了時に削除する。

#### 開発側で受け取ったレポートを調べる

Windows PowerShell では次のように実行する。

```powershell
.\kikyo2.exe --replay-diagnostic .\kikyo2-diagnostic.json | Out-String
```

macOS のターミナルからは `Kikyo2.app/Contents/MacOS/kikyo2 --replay-diagnostic kikyo2-diagnostic.json` を使う。記録時と同じ版で再生すると、判定経路の差と入力者の期待との差を切り分けやすい。

- `recognition` に候補・確定したキーの組、予定出力、時刻を表示する。 `differences` に記録との不一致を出し、不一致がある場合は終了コードが非ゼロになる。配列表と判定設定はレポートから読み込む。
- `complete` が偽なら、`replay_started`、`skipped_steps`、`dropped`、`omitted` を確認する。フックで観測できたキー数は `hook_events` に表示する。
- `adapter` の `generation` とマイクロ秒時刻で、フォーカス・IME・除外による透過や破棄、OS への出力を追える。Windows の `send_input` の受理数や macOS の `cg_event_posted_unconfirmed` の投稿数から、OS 側まで進んだことを確認できる。最終的にアプリに表示された文字は報告の「実際の結果」で照合する。
