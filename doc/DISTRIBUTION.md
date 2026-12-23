# 配布試作

Rust と Python 3 をインストールした Windows または macOS で、リポジトリ直下から実行する。

```text
python scripts/package_release.py
```

`artifacts/distribution` に現行ホスト向けの ZIP を出力する。ファイル名にはバージョン、OS、CPU を含める（例 `Kikyo2-v0.1.5-windows-amd64.zip`）。Windows ではポータブル EXE、macOS では `Kikyo2.app` を収める。配列、キーマップ、ライセンス（`LICENSE`）、文書も同梱する。

アプリのバージョンは実行ファイルに `--version` を付けて確認できる。現在のバージョンは `0.1.5`（Cargo パッケージ、Windows のバージョン情報リソース、インストーラー、macOS の `Info.plist` で共通）。

Windows では ZIP を展開し、PowerShell で `.\kikyo2.exe --help` を実行する。設定ファイルを使う場合はそのパスを引数に渡す。配列を変更する場合やログイン時起動を登録する場合は、[OS 別の操作手順](PLATFORM-INPUT.md)を参照する。

macOS では `Kikyo2.app/Contents/MacOS/kikyo2 --request-permissions` をターミナルから実行し、アクセシビリティと入力監視を許可する。設定ファイルは同じ実行ファイルの引数に渡せる。macOS の生成・起動確認と、署名・公証は残っている。

設定画面は Windows で WebView2 Runtime、macOS で WKWebView を使用する。Windows のアイコン埋め込みには Windows SDK のリソースコンパイラを使用する。配布物には設定画面とアイコンを内蔵する。

定義ファイルの見本は Windows では実行ファイル横の `layout`、macOS では `Kikyo2.app/Contents/Resources/layout` に収める。

設定画面の「配列定義ファイルを選ぶ」から、配布物の `layout` にあるファイルを選んで登録する。登録は選んだファイルを参照する。 [初回起動と配列の登録](PLATFORM-INPUT.md#初回起動と配列の登録)

## Windows インストーラー

通常の ZIP のほか、Inno Setup 6 がある Windows では同じファイルから管理者権限不要のインストーラーを作成できる。

```powershell
python scripts/package_release.py --installer --iscc 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'
```

インストール先はユーザーのローカルアプリデータで、スタートメニューに常駐起動と設定の項目を作る。WebView2 が必要な場合は別途導入する。Windows x64 の 0.1 では、一時フォルダーへの試験インストール、ポータブル版との実行ファイル・配列・マップの照合、バージョン表示、アンインストールを確認した。

Windows x64 の 0.1.4 では、ポータブル ZIP と Inno Setup インストーラーの生成、ZIP の整合性と同梱ファイル、展開した EXE のバージョン表示を確認した。インストール操作と実打鍵は未確認。macOS は Apple Silicon と Intel 向けの cargo check まで確認した。配布用 .app のリンクと動作確認は macOS 環境で行う。

Windows x64 の 0.1.5 では、現行の配列定義 12 ファイルを収めたポータブル ZIP を生成した。ZIP の整合性と同梱ファイル、展開した EXE の Release ビルドとの一致、x64 形式、バージョン表示とヘルプを確認した。実打鍵は未確認。
