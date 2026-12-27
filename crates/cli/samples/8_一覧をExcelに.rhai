// 選んだPDFの全部から図番と図名を読み、1つのExcelの一覧にする

// ■ 一覧
//   pdf.row(一覧の名前, [見出し, …], [値, …]) で、Excelの表に1行足す。ExcelのVBAの Cells(行, 列).Value = … に当たる。
//   何個のPDFに動かしても、同じ名前の一覧は1つのExcelファイル（.xlsx）にまとまる。行は選んだPDFの順。
//   1列目の「ファイル」は自動で入る。
//   見出しと範囲を変えれば、請求書の「日付・合計金額」や、検査表の「判定」の一覧にもなる。

let number = pdf.read(1, pdf.area(1, "右下", mm(10), mm(10), mm(60), mm(12)));   // ここを書類に合わせて直す
let title  = pdf.read(1, pdf.area(1, "右下", mm(10), mm(22), mm(60), mm(12)));   // その上の段
number.trim();

// ■ 要確認
//   warn や throw の理由は、一覧の最後の「要確認」の列に入る。読めなかった物が、黙って抜け落ちることはない。

if number == "" {
    warn("図番を読めません");
}

pdf.row("一覧", ["図番", "図名", "ページ数"], [number, title, pdf.pages]);

// PDFの名前も変えて保存したいときは、ここに pdf.save("図番/" + safe_name(number)); を足す
