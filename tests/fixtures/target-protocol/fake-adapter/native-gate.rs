//! Execute a synthetic source check in the native gate runner's staged package.
use std::io::{self, Write};
use std::path::PathBuf;
use std::{env, fs, process::ExitCode};

fn main() -> io::Result<ExitCode> {
    let mut args = env::args_os().skip(1);
    let check = PathBuf::from(args.next().expect("check path"));
    assert_eq!(args.next().unwrap(), "--mode");
    let mode = args.next().unwrap().into_string().unwrap();
    assert!(args.next().is_none());
    let package = env::current_dir()?;
    let package = package.file_name().unwrap().to_str().unwrap();
    let (source, symbol) = match package {
        "api" => ("server.ts", "planTask"),
        "cli" => ("main.ts", "handle"),
        "planner" => ("plan.ts", "planTask"),
        _ => panic!("unexpected package"),
    };
    if fs::read_to_string(&check)? != package
        || !fs::read_to_string(PathBuf::from("src").join(source))?.contains(symbol)
    {
        eprintln!("fixture gate: {package} source is not the expected synthetic content");
        return Ok(ExitCode::FAILURE);
    }
    let mut marker = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(check.with_file_name("gate-markers.txt"))?;
    writeln!(marker, "{mode}:@fixture/{package}")?;
    println!("fixture gate ok: {mode}");
    Ok(ExitCode::SUCCESS)
}
