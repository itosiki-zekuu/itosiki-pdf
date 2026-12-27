# 不具合報告と改善提案

再現できる最小の手順、期待した結果、実際の結果を Issues に書いてください。例として「3ページの資料を3・1・2の順に保存したら、別のビューアで2ページになった」のように、元の状態と保存後の状態が分かると調査しやすくなります。

- 仕事の資料、パス、顧客名、個人情報や実際の帳票を載せないでください。必要なら架空の文字と図形で作り直してください。
- セキュリティに関する報告は [SECURITY.md](SECURITY.md) を参照してください。

## コード・翻訳・文書の提案

**要望・質問・不具合や実機での動作報告だけならCLAは不要です。** macOS、Apple Silicon、Windows on ARM などの報告にはOS、CPU、アプリの版と試した操作を添えてください。実装を提出する場合は、[利用許諾契約書第7条](LICENSE.md) と [CLA 第1.0版](CLA.md) を先に読んでください。著作権を保持しながら、管理者に有償の別条件で再許諾する権利を認める契約です。

1. 大きな移植は最初に Issue で対象と検証方法を相談してください。[ビルド手順](BUILD.md) に従い、試した環境と未検証の範囲を PR に書いてください。
2. **自分で権利を許諾できる個人**は、初回PRの会話欄に次の英文だけを独立した新規コメントとして投稿してください。意味は「個人としてItosiki PDF CLA第1.0版に同意し、自分の貢献を許諾する権限があることを確認します」です。代理投稿、引用、編集したコメント、PR本文だけでは受け付けません。

```text
I agree to the Itosiki PDF CLA v1.0 as an individual and confirm I have the right to license my contributions.
```

3. 同じ版・同じ権限での次回以降は、初回の同意があるPR番号を本文の独立した行に `CLA: #123` の形式で記載します。複数なら1行ずつ記載します。過去のPRが不明なら改めて同意してください。権利者や条件が変わった場合は再確認します。
4. **複数人で書いた場合**は各権利者の確認が必要です。勤務先等が権利を持つ場合は個人として同意せず、[法人等の手順](docs/cla-entity.md) を確認してください。
5. 第三者の素材やコードの出典・条件、共同著者、AI生成部分を明記してください。権利確認が済むまで採用を保留します。一般向けの独自配布は許可されません。

[管理者の確認・記録手順](docs/cla-review.md)

## English

Reports and feature requests need no CLA. For ports, include OS, architecture, test results and untested areas. Read the [English CLA](CLA.en.md) and [governing Japanese terms](CLA.md) first. You keep copyright and allow paid relicensing. On your first PR, post the exact sentence shown above as a new standalone conversation comment from your own account. Do not edit it. On later PRs under the same terms and authority, add a separate line `CLA: #123` in the description referring to the original PR, or agree again. Each contributor must be covered. If an employer owns rights, follow the [entity procedure](docs/cla-entity.md). Disclose coauthors, third-party sources, licenses and AI-generated portions. Keep private documents out of public issues and PRs.
