use std::env;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let (Some(parent), None) = (args.next(), args.next()) else {
        eprintln!("Usage: wavebox-export-fixture <output-parent>");
        return ExitCode::FAILURE;
    };

    match wavebox::export_fixture(Path::new(&parent)) {
        Ok(path) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Export failed: {error}");
            ExitCode::FAILURE
        }
    }
}
