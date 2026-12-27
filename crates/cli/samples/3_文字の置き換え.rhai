// 会社名などの決まった文字を置き換える。見つからないPDFは、注意として知らせる

let before = "旧会社名";                  // let で、値に名前を付ける。ここを直して使う
let after = "新会社名";

// ■ 命令が返す値
//   pdf.replace は、書き換えた数を返す。受け取って、結果を確かめるのに使える。
//   文字がデータとして入っていないPDF（スキャンした紙など）では 0 になる。

let count = pdf.replace(before, after);
if count == 0 {
    warn(`「${before}」が見つかりません`);   // 結果の一覧に、注意として出る
} else {
    print(`${count}か所を置き換えました`);   // 結果の一覧に、メモとして出る
    pdf.save(pdf.name + "_置き換え");
}
