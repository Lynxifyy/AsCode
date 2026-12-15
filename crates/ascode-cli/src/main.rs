fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(ascode_cli::run(std::env::args().skip(1)) as u8)
}
