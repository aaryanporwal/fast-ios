//! The fast-ios command-line tool.
#![forbid(unsafe_code)]

fn main() {
    let argv: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    std::process::exit(fios_cli::app::main(argv));
}
