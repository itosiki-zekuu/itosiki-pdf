# ビルドと配布物の確認 / Build

Windows x64 では Git、Rustup、Visual Studio の C++ ビルドツールと Windows SDK を用意し、対象のタグまたはコミットを取得したフォルダーで実行します。ツールチェーンは [rust-toolchain.toml](rust-toolchain.toml) で指定します。初回の依存部品取得には通信が必要です。

```powershell
git rev-parse HEAD
rustc -Vv
cargo xtask check
cargo xtask dist
python scripts/check_dist.py
```

**English.** Use Rustup, the MSVC C++ build tools and Windows SDK on Windows x64. Run from a clean checkout of the release commit. Python 3.11+ is only needed for the last packaging check, not to run the viewer.

- 開発中の確認は check、配布用は dist だけでテストとビルドができます。dist は clippy とワークスペースのテストに成功してから配布物を作ります。
- 配布確認には Python 3.11 以上の標準ライブラリを使います。既定の出力先は target です。別の出力先は `python scripts/check_dist.py 出力先` と指定します。
- setup.exe と portable.zip、latest.json の版とファイル名、セットアップのハッシュ、ZIPの構成、同梱文書と実行ファイルを照合し、SHA256SUMS.txt を出力します。ビルドし直した場合は照合し直してください。
- Windows の通常のビルドと Linux からの x86_64-pc-windows-gnu 向けビルドではバイナリが異なり得ます。再現可能ビルドの保証はありません。
- [Windows CI](.github/workflows/check.yml) は手動またはPRで起動し、検査後のファイルを成果物に保存します。自動で一般公開はしません。
