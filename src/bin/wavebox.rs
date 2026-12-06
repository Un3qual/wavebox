use std::{ffi::OsStr, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => wavebox::run_preview_deck(),
        [option] if option == OsStr::new("--demo") => match run_demo() {
            Ok(exit) => exit,
            Err(error) => {
                eprintln!("Could not prepare the demo catalog: {error}");
                ExitCode::FAILURE
            }
        },
        [option, catalog] if option == OsStr::new("--catalog") => {
            wavebox::run_catalog_deck(catalog.into())
        }
        _ => {
            eprintln!("Usage: wavebox [--catalog <catalog.sqlite> | --demo]");
            ExitCode::FAILURE
        }
    }
}

fn run_demo() -> Result<ExitCode, Box<dyn std::error::Error + Send + Sync>> {
    let directory = tempfile::Builder::new().prefix("wavebox-demo-").tempdir()?;
    let catalog = wavebox::prepare_rx3_test_catalog(directory.path())?;
    Ok(wavebox::run_catalog_deck(catalog))
}
