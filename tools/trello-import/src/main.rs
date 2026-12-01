use std::{env, fs::File, path::Path, process::ExitCode};
fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 2 {
        eprintln!("Usage: trello-import input.json fresh-output-directory");
        return ExitCode::from(2);
    }
    match File::open(&args[0])
        .and_then(|f| trello_import::vault::write_vault(f, Path::new(&args[1])))
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Conversion failed: {e}");
            ExitCode::FAILURE
        }
    }
}
