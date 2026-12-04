use std::{error::Error, path::Path, process::ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error + Send + Sync>> {
    let usage = "Usage: wavebox-import-playlist <collection.xml> <catalog.sqlite> [<folder> ...] <playlist>";
    let mut arguments = std::env::args_os().skip(1);
    let xml = arguments.next().ok_or(usage)?;
    let catalog = arguments.next().ok_or(usage)?;
    let playlist = arguments
        .map(|part| {
            part.into_string()
                .map_err(|_| "Playlist names must be UTF-8")
        })
        .collect::<Result<Vec<_>, _>>()?;
    if playlist.is_empty() {
        return Err(usage.into());
    }
    let report =
        wavebox::import_rekordbox_playlist(Path::new(&xml), Path::new(&catalog), &playlist)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
