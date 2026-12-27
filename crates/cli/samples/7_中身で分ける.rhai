// PDFの中の文字を見て、請求書・見積書・その他のフォルダーに分ける

// ■ 調べて、分ける
//   pdf.count("文字") は見つかった数。if と else で、数によって行き先を変える。
//   元のPDFは動かさず、分けたフォルダーに写しを作る。

let folder = if pdf.count("請求書") > 0 {
    "請求書"
} else if pdf.count("見積書") > 0 {
    "見積書"
} else {
    warn("どちらの文字も見つかりません。目で確かめてください");
    "その他"
};
pdf.save(folder + "/" + pdf.name);
