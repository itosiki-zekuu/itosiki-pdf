# 通信と保存先 / Privacy

通常のPDF閲覧・編集と、保存済みマクロの実行はオフラインで利用できます。

| 機能 | 外部とのやり取り |
|---|---|
| インストール版 | 初期設定では起動後に Windows の curl で [更新情報](https://raw.githubusercontent.com/itosiki-zekuu/itosiki-pdf/main/latest.json) を取得します。更新操作では同じ場所からインストーラーを取得します。PDFの名前や内容はこの要求に含めません。接続先にはIPアドレスなど通常の接続情報が伝わります。 |
| ポータブル版 | アプリの更新確認を行いません。初回から更新の通信を避けたい場合はこちらを選んでください。 |
| MCP | 同梱の itosiki.exe は標準入出力でAIクライアントと通信します。クライアントの設定により、指示、パス、抽出文字、ページ画像などが外部へ送られます。 |
| 外部リンク・共有フォルダー | ブラウザーやOSが外部と通信することがあります。 |

F1 の下部で起動時の確認を停止できます。これはAIクライアントの設定には影響しません。社外に出せない資料は外部AIに渡さず、画面やローカルのCLIを利用してください。

## PCに残るもの

シェルフ、マクロ、しおり、閲覧位置などはインストール版では `%LOCALAPPDATA%\ItosikiPDF`、ポータブル版では隣の「データ」に保存します。インストール版を削除しても利用者のデータは残ります。USBメモリーを渡す前に中身を確認してください。共有用には未使用の配布ZIPを使ってください。

**English.** The installed app checks GitHub for updates on startup. Disable this in F1 or choose portable to avoid the first check. Update requests do not include PDF names or content. External AI clients may transmit document data. Local user data can persist after uninstall.

実装は [更新確認](crates/app/src/update.rs) と [MCP](crates/cli/src/mcp.rs) で確認できます。
