// 選んだPDFを名前の順に1つにつなぎ、つなぐ前の名前を各ページの左上に入れる

// ■ main と files
//   fn main(files) と書くと、PDFごとではなく、全部で1回だけ動く。
//   files は、選んだPDFの並び。1つ1つが、これまでの pdf と同じ物。VBAの Workbooks に当たる。
//   名前の順に入っていて、2.pdf は 10.pdf より前になる。

fn main(files) {
    for one in files {                    // one は、つける名前。pdf と同じ命令が使える
        one.text("全部", "左上", one.name, #{size: 8, color: "#475467"});
    }
    let book = join(files);               // つないだ、新しいPDF
    print(`${files.len()}個をつないで、${book.pages}ページになりました`);
    book.save("結合_" + today());
}
