fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match mgit::cli::run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("mgit: {}", e);
            1
        }
    };
    std::process::exit(code);
}
