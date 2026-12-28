#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod sidebar;
mod svn;
mod tools;

use std::io::Write;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Err(error) = run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run(args: &[&str]) -> anyhow::Result<()> {
    match args {
        ["svn", "sidebar"] => sidebar::run()?,
        ["svn", rest @ ..] => {
            let svn = svn::Svn::new(std::env::current_dir()?);
            std::io::stdout().write_all(&svn::dispatch(&svn, rest)?)?;
        }
        ["--version"] => println!("winc-svn-ui {}", env!("CARGO_PKG_VERSION")),
        _ => anyhow::bail!("Invalid Winc SVN command"),
    }
    Ok(())
}
