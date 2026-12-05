use std::env;
use std::path::Path;
use std::process::ExitCode;

use wavebox::FixtureRevision;

fn main() -> ExitCode {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let hfs_plus = args.first().is_some_and(|arg| arg == "--hfs-plus");
    let args = if hfs_plus { &args[1..] } else { &args[..] };
    let (target, result) = match args {
        [mode, revision, destination] if mode == "--managed" => {
            let revision = match revision.to_str() {
                Some("original") => FixtureRevision::Original,
                Some("edited") => FixtureRevision::Edited,
                _ => return usage(),
            };
            let target = Path::new(destination);
            let result = wavebox::export_managed_fixture(target, hfs_plus, revision);
            (target, result.map(|()| target.to_owned()))
        }
        [mode, parent] if mode == "--rx3-catalog" && !hfs_plus => {
            let target = Path::new(parent);
            (
                target,
                wavebox::prepare_rx3_test_catalog(target)
                    .map_err(|error| error as Box<dyn std::error::Error>),
            )
        }
        [mode, destination] if mode == "--recover" && !hfs_plus => {
            let target = Path::new(destination);
            let result = wavebox::recover_managed_export(target);
            (target, result.map(|()| target.to_owned()))
        }
        [parent] if parent != "--recover" && parent != "--managed" && parent != "--rx3-catalog" => {
            let target = Path::new(parent);
            let result = if hfs_plus {
                wavebox::export_fixture_for_hfs_plus(target)
            } else {
                wavebox::export_fixture(target)
            };
            (target, result)
        }
        _ => return usage(),
    };
    match result {
        Ok(path) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}: {error}", target.display());
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("Usage: wavebox-export-fixture [--hfs-plus] <output-parent>");
    eprintln!(
        "       wavebox-export-fixture [--hfs-plus] --managed <original|edited> <destination>"
    );
    eprintln!("       wavebox-export-fixture --recover <destination>");
    eprintln!("       wavebox-export-fixture --rx3-catalog <output-parent>");
    ExitCode::FAILURE
}
