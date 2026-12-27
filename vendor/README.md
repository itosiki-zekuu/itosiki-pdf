# 取り込んだライブラリー

crates.io の版に小さな変更を加えて使うもの。上流に同じ機能が入ったら、写しを消して元に戻す。

## hayro 0.10.0（MIT または Apache-2.0、<https://github.com/LaurenzV/hayro>、`3edadef1`）

`src/`以外の不要なファイル（examples、CHANGELOG、Cargo.lock）を除き、次を変えた。

- **帯ごとの矩形の濃さ**（`DisplayList::draw_band`、`path.rs`）: 単色で軸に沿う矩形の上下端をページ座標で一度単精度に丸めてから帯の原点を引く。単一の描画領域の上限を超える深い拡大位置は局所精度を優先する。
- **細い線**（`path.rs`、`RenderSettings::min_line_width`）: 元は1画素より細い線を1画素幅の濃い線に太らせるため、
  細線の多い図面が黒くつぶれる。下限の太さを選べるようにした。初期値は元と同じ1.0。
- **画像の使い回し**（`image_cache.rs`、`image.rs`、`RenderCache::with_images`）: 元は描くたびに画像を展開し直す。
  帯に分けて並列に描くと、帯の数だけ同じ展開をくり返していた。展開した画像と縮小済みの画像を、
  上限付き（使っていない物から捨てる）でスレッド間で共有する。他のスレッドが展開中なら終わるのを待つ。
  256x256画素より小さい画像と、1色で塗る型抜き画像（ImageMask）は対象外。
- **範囲外の文字**（`glyph.rs`の`is_outside`）: 元は描く範囲の外の文字も字形を作っていた。帯に分けると、
  どの帯もページ全部の字形を作ることになるので、輪郭が範囲に掛からない文字は飛ばす。絵は変わらない。
- **描画手順の使い回し**（`display_list.rs`の`DisplayList`、`render_into`は廃止）: 元は描くたびにページの命令を読み直す。
  帯に分けて並列に描くと、帯の数だけ同じ解釈をくり返していた。解釈した結果を1回だけ記録し、どの倍率・どの範囲にも
  使い回す。範囲に掛からない物とクリップの中身は、まとめて飛ばす。
- **字形の共用**（`glyph.rs`、`glyph_cache.rs`）: 元はスレッドごとに同じ字形を作っていた。下の`SharedMap`で共用する。

## hayro-interpret 0.10.0（MIT または Apache-2.0、同じ版）

`src/`と`assets/`（色変換の定義。CGATSのライセンスは同じフォルダー）以外の不要なファイル（examples、CHANGELOG、
Cargo.lock）を除き、次を変えた。

- **文字の送り幅**（`font/mod.rs`、`interpret/text.rs`、`PositionedGlyph::{origin, advance}`）: 元は字形を描くための
  変換しか分からない。縦書きの原点のずれと、代わりのフォントを幅に合わせる伸縮が混ざっていて、文字の枠を決められない。
- **文字の出どころ**（`font/mod.rs`の`GlyphSource`、`context.rs`の`Context::forms`、`interpret/`、`x_object/form.rs`）:
  元は描かれた文字が、PDFのどの命令の何バイト目から来たのか分からない。文字を1つずつ取り除けるように、図形（Form
  XObject）の呼び出し、命令の番号、文字列の中の位置と、抜いた分を埋める送り量を文字に付ける。
- **フォントの名前と書体**（`GlyphRun::font_description`）: 下の`Font::description`を渡す。
- **見えない物も読む**（`InterpreterSettings::show_all`、`context.rs`、`ocg.rs`、`interpret/text.rs`）: 元は隠れた
  レイヤーと、代わりのフォントに字形が無い文字を飛ばす。範囲を消すときに見落とすと内部に残るので、読めるようにする。
- **記録に向いた渡し方**（`device.rs`の`draw_x_object_image`、`types.rs`の`StencilImage::paint`、`interpret/path.rs`）:
  画像を展開する前に、どの画像かだけを渡す。面積の無い塗りを線に変える処理は、倍率で結果が変わるので描く側（hayro）へ移した。

## hayro-font 0.6.0（MIT または Apache-2.0、同じリポジトリ）

`src/`と`assets/`以外の不要なファイルを除き、次を変えた。どれも、埋め込まれていない日本語フォントの代わりを使うためのもの。

- **縦書きの約物**（`cid.rs`、`program/mod.rs`の`vertical_glyphs`）: 元は代わりのフォントでも横書きの字形のまま描くため、
  縦書きの「、。」「ー」やかっこの向きと位置が違う。フォントの表（GSUBの`vert`）、無ければUnicodeの縦書き用の文字から
  縦用の字形を選ぶ。長音にはUnicodeの縦書き用の文字が無いので、全角ダッシュの物で代える。
- **UTF-8でない名前**（`lib.rs`、`FallbackFontQuery::raw_name`）: 元はShift_JISの名前（「ＭＳ 明朝」など）を捨てる。
  元のバイトのまま渡し、読み方は呼び出し側に任せる。
- **等幅**（`lib.rs`、`FallbackFontQuery::is_fixed_pitch`）: 欄はあるのに値が入っていなかった。
- **名前と書体**（`lib.rs`、`Font::description`）: 元は、埋め込まれたフォントの名前や太字・明朝の別を知るのに、
  フォントのデータを丸ごと作る必要があった。フォントの辞書から分かる分だけを、どの種類のフォントでも返す。比べられるように`PartialEq`も付けた。
- **代わりのフォントの幅**（`lib.rs`、`cid.rs`、`OutlineGlyph::fallback_width`）: 元はPDFに書かれた幅しか分からない。
  幅の表が無いPDFを直すために、文字の番号（CID）と、代わりのフォントでの本当の幅を渡す。
- **スレッド間の共用**（`shared.rs`の`SharedMap`ほか、各所の`Rc`を`Arc`へ）: 元の控えは1つのスレッドでしか使えない。
  同じ物を同時に頼まれても作るのは1回だけで、ほかのスレッドは終わるのを待つ。

## gpui_platform_windows 0.3.0（Apache-2.0、<https://github.com/zed-industries/gpui>）

GPUIのWindows側。README、Cargo.lock、Cargo.toml.origを除き、次を変えた。

- **待っている間は描かない**（`pacing.rs`、`platform.rs`、`window.rs`、`events.rs`）: 元は何も変わらなくても、画面の更新の
  たびに全部の窓を起こす。描く用事のある窓だけを起こし、用事の無い窓は250msおき、見える窓が無ければさらに間を空ける。
- **GPUの準備を先に始める**（`platform.rs`）: 元は最初の窓を作るときに始める。起動の最初に別スレッドで始め、窓を作るときに受け取る。
- **最大化で開く**（`window.rs`）: 元は普通の大きさで出してから最大化する。最初から最大化で出す。
- **ドロップの聞き直し**（`window.rs`）: 元は窓に入った時のファイル名を使う。落とすまで名前が決まらない相手（圧縮ソフトなど）が
  あるので、落とした時に聞き直し、違っていれば新しい方を使う。
