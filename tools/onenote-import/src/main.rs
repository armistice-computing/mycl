//! onenote-import <notebook folder or .one file> <new folder for the Markdown>

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().collect();
    if arguments.len() != 3 {
        eprintln!("Turn a OneNote notebook into a folder of Markdown notes for Mycl's vault import.\n");
        eprintln!("usage: onenote-import <notebook folder, or one .one file> <new folder for the notes>\n");
        eprintln!("The notebook folder is what OneDrive gives when you download a notebook's folder,");
        eprintln!("or the folder of OneNote for Mac's backup files. The new folder must not exist yet.");
        return ExitCode::from(2);
    }
    let (source, destination) = (Path::new(&arguments[1]), Path::new(&arguments[2]));
    let output = match onenote_import::convert(source) {
        Ok(output) => output,
        Err(error) => {
            eprintln!("Nothing was written. {error}");
            return ExitCode::from(1);
        }
    };
    if let Err(error) = onenote_import::write(&output, destination) {
        eprintln!("Nothing was written. {error}");
        return ExitCode::from(1);
    }
    let report = &output.report;
    println!(
        "Read {} section(s), {} page(s), {} picture(s), {} attached file(s), {} table(s).",
        report.sections, report.pages, report.pictures, report.attached_files, report.tables
    );
    if report.ink + report.unknown > 0 || !report.notes.is_empty() {
        println!(
            "Not carried over: {} handwriting or drawing(s), {} unknown piece(s), {} note(s). See \"{}\".",
            report.ink,
            report.unknown,
            report.notes.len(),
            onenote_import::REPORT_FILE
        );
    }
    println!("The notes are in {}", destination.display());
    println!("In Mycl: Settings, Import, choose that folder.");
    ExitCode::SUCCESS
}
