use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match no_peeking::cli::run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("no-peeking: {message}");
            eprintln!("run 'no-peeking --help' for usage");
            ExitCode::from(2)
        }
    }
}
