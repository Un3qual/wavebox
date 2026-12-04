use std::{ffi::OsStr, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => wavebox::run_preview_deck(),
        [option, catalog] if option == OsStr::new("--catalog") => {
            wavebox::run_catalog_deck(catalog.into())
        }
        _ => {
            eprintln!("Usage: wavebox [--catalog <catalog.sqlite>]");
            ExitCode::FAILURE
        }
    }
}
