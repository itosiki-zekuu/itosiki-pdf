# 同梱部品とライセンス

このページは、第三者の著作物と同梱文書を確認するための索引です。各部品にはそれぞれの利用条件が適用されます。配布版では「ライセンス.txt」を参照してください。

| 部品 | 確認先 |
|---|---|
| Droid Sans Fallback | The Android Open Source Project、Apache-2.0 |
| GPUI の入力欄のサンプルを改変した部分 | Zed Industries, Inc.、[Apache-2.0](crates/app/LICENSE-APACHE)。`crates/app/src/text_input.rs` |
| 改変した hayro 系列、GPUI 関連 | [変更内容と出典](vendor/README.md) と各ディレクトリのライセンス |
| その他のRust依存部品 | [Cargo.lock](Cargo.lock) と、配布対象ごとに生成するライセンス本文 |

[収集処理](xtask/src/licenses.rs) は通常の依存関係を列挙して、各ディレクトリ直下の LICENSE、LICENCE、COPYING、NOTICE、COPYRIGHT などを集めます。依存関係の一覧と配布物の内容は異なる場合があります。埋め込み素材、個別の例外条件やサブディレクトリの表示義務については別途確認します。
