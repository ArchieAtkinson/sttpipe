mod cli;
mod leader;
mod overlay;

fn main() {
    let code = cli::run(
        std::env::args().skip(1).collect(),
        &sttpipe_toolkit::config::Env::from_process(),
    );
    std::process::exit(code);
}
