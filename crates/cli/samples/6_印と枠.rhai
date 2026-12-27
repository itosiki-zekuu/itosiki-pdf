// 1ページ目に赤い「社外秘」の印と、右下に検印の枠を入れる

// ■ #{ } は、細かい指定
//   命令の最後に #{名前: 値, 名前: 値} と足すと、大きさや色を変えられる。書かなければ、おまかせになる。
//     size 文字の大きさ   color 色   margin 端からの余白   white 文字の下を白く   line_width 線の太さ

pdf.text(1, "右上", "社外秘", #{size: 18, color: "#d92d20", margin: mm(12)});

// ■ 自分の命令を作る
//   fn 名前(受け取る物) { … } で、何度も使う手順をまとめられる。pdf は外から渡す。

fn stamp_box(pdf, right, title) {
    let area = pdf.area(1, "右下", right, mm(12), mm(20), mm(20));
    pdf.box(1, area);                                               // 枠
    pdf.text_at(1, area[0] + mm(2), area[1] + mm(1), title, #{size: 8});   // area[0] は左、area[1] は上
}

stamp_box(pdf, mm(12), "承認");
stamp_box(pdf, mm(32), "確認");
stamp_box(pdf, mm(52), "作成");

pdf.save(pdf.name + "_検印");
