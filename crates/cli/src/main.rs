fn main() {
    let args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    if let Err(e) = itosiki_cli::start(args) {
        eprintln!("エラー: {e}");
        std::process::exit(1);
    }
}
