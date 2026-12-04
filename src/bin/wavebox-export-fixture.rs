use std::env;
use std::ffi::OsStr;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let first = args.next();
    let hfs_plus = first.as_deref() == Some(OsStr::new("--hfs-plus"));
    let parent = if hfs_plus { args.next() } else { first };
    let (Some(parent), None) = (parent, args.next()) else {
        eprintln!("Usage: wavebox-export-fixture [--hfs-plus] <output-parent>");
        return ExitCode::FAILURE;
    };

    let parent = Path::new(&parent);
    let result = if hfs_plus {
        wavebox::export_fixture_for_hfs_plus(parent)
    } else {
        wavebox::export_fixture(parent)
    };
    match result {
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
