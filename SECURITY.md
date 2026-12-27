# 配布物の確認と問題の報告 / Security

## ダウンロードしたファイルを確認する

公開元が `itosiki-zekuu/itosiki-pdf` であることを確認し、同じ場所の [SHA256SUMS.txt](SHA256SUMS.txt) と照合します。PowerShell でファイル名を実物に置き換えてください。

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath '.\ItosikiPDF-バージョン-portable.zip'
```

64桁すべてを大文字・小文字を区別せずに比較します。不一致や配布元に疑問がある場合は実行しないでください。同じ場所のハッシュ値だけでは、配布元の真正性やソースとの一致までは確認できません。自分で作る場合は [BUILD.md](BUILD.md) を参照してください。

## 通信しないことを確かめる

ポータブル版は、ネットを切ったままでも全部の機能が使えます（外部AIを使う場合を除く）。インストール版の通信は更新の確認だけで、F1で止められます。Windowsの「リソース モニター」の「ネットワーク」でも見られます。

## 消した内容が残っていないか確かめる

[範囲を消す](docs/erase.md) に、消える物・残る物と確かめ方があります。

## コードを確認するとき

| 確認したいこと | 入口 |
|---|---|
| 通信先、更新ファイルの取得とSHA-256照合 | [update.rs](crates/app/src/update.rs) |
| インストール時の変更 | [setup](crates/setup/src) |
| AIへ返す情報、受け付ける操作 | [mcp.rs](crates/cli/src/mcp.rs) と [tools.rs](crates/cli/src/tools.rs) |
| 配布物の構成と依存部品 | [xtask](xtask/src/main.rs)、[Cargo.lock](Cargo.lock)、[vendor](vendor/README.md) |

墨消し後も、タイトル、しおり、添付ファイルなどに情報が残ることがあります。配布する前に別のビューアで検索・コピー・添付の確認をしてください。

## 問題を見つけたら

通常の不具合は Issues へ。脆弱性の詳細は公開せず、Security タブの **Report a vulnerability** が使える場合はそこから非公開で報告してください。表示されなければ、詳細を伏せて非公開窓口の案内だけを求めてください。実際の業務資料、顧客名、個人情報は送らないでください。

**English.** Check downloads with PowerShell and compare the entire digest with SHA256SUMS.txt. Report vulnerabilities privately via the Security tab when enabled. Do not post sensitive documents or exploit details in Issues.
