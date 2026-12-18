//! jardin-dither: makes Jardin's dithered art (ui/art).
//!
//!     jardin-dither generate <dir>   write every picture (and a README) into <dir>
//!     jardin-dither check <dir>      fail if a file in <dir> is missing or differs
//!     jardin-dither list             what each picture is, its size and seed
//!     jardin-dither band <file.png> [--edge top|bottom] [--width N] [--height N] [--seed N]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use jardin_dither::art::{self, Asset, Edge};
use jardin_dither::dither::{Scan, floyd_steinberg};
use jardin_dither::pngio;
use jardin_dither::scene::Ink;

const USAGE: &str = "\
jardin-dither: Jardin's 1-bit dithered art

  jardin-dither generate <dir>   write every picture (and a README) into <dir>
  jardin-dither check <dir>      fail if a file in <dir> is missing, differs from what generate writes, or is left over
  jardin-dither list             what each picture is, its size and seed
  jardin-dither band <file.png> [--edge top|bottom] [--width N] [--height N] [--seed N]
                                 one band edge, for trying out sizes and seeds";

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("jardin-dither: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("generate") => generate(&dir_arg(args)?),
        Some("check") => check(&dir_arg(args)?),
        Some("list") => {
            print!("{}", art::readme(&art::catalogue()));
            Ok(())
        }
        Some("band") => band(&args[1..]),
        Some("-h" | "--help" | "help") | None => {
            println!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(format!("no command {other:?}\n\n{USAGE}")),
    }
}

fn dir_arg(args: &[String]) -> Result<PathBuf> {
    match args {
        [_, dir] => Ok(PathBuf::from(dir)),
        _ => Err(format!("give one folder\n\n{USAGE}")),
    }
}

/// Every file `generate` writes: (name, bytes).
fn outputs() -> Result<Vec<(String, Vec<u8>)>> {
    let assets: Vec<Asset> = art::catalogue();
    let mut files = Vec::new();
    for a in &assets {
        files.extend(a.files().map_err(|e| format!("{}: {e}", a.name))?);
    }
    files.push(("README".to_string(), art::readme(&assets).into_bytes()));
    Ok(files)
}

fn generate(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (name, bytes) in outputs()? {
        let path = dir.join(&name);
        std::fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("{} ({} bytes)", path.display(), bytes.len());
    }
    Ok(())
}

fn check(dir: &Path) -> Result<()> {
    let mut stale = Vec::new();
    let outputs = outputs()?;
    // A picture generate no longer writes is left over from an older catalogue.
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut extra: Vec<String> = entries
            .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
            .filter(|n| n.ends_with(".png") && !outputs.iter().any(|(o, _)| o == n))
            .collect();
        extra.sort();
        stale.extend(
            extra
                .into_iter()
                .map(|n| format!("{n} isn't made any more")),
        );
    }
    for (name, bytes) in outputs {
        match std::fs::read(dir.join(&name)) {
            Ok(have) if have == bytes => {}
            Ok(_) => stale.push(format!("{name} differs")),
            Err(_) => stale.push(format!("{name} is missing")),
        }
    }
    if stale.is_empty() {
        println!("{}: up to date", dir.display());
        Ok(())
    } else {
        Err(format!(
            "{}: {} (run jardin-dither generate {})",
            dir.display(),
            stale.join(", "),
            dir.display()
        ))
    }
}

fn band(args: &[String]) -> Result<()> {
    let (mut file, mut edge, mut width, mut height, mut seed) =
        (None, Edge::Top, 480usize, 64usize, 1u64);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match a.as_str() {
            "--edge" => {
                edge = match value("--edge")?.as_str() {
                    "top" => Edge::Top,
                    "bottom" => Edge::Bottom,
                    other => return Err(format!("--edge is top or bottom, not {other:?}")),
                }
            }
            "--width" => width = number(&value("--width")?)?,
            "--height" => height = number(&value("--height")?)?,
            "--seed" => seed = number(&value("--seed")?)?,
            f if f.starts_with("--") => return Err(format!("no option {f}")),
            f => file = Some(PathBuf::from(f)),
        }
    }
    let file = file.ok_or("give the file to write")?;
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return Err("width and height are 1 to 4096".into());
    }
    let mask = floyd_steinberg(&art::band_edge(width, height, seed, edge), Scan::default());
    let bytes = pngio::encode(&mask, Ink::Band.preview_rgb()).map_err(|e| e.to_string())?;
    std::fs::write(&file, &bytes).map_err(|e| format!("{}: {e}", file.display()))?;
    println!(
        "{} ({} bytes, {:.1}% set)",
        file.display(),
        bytes.len(),
        mask.density() * 100.0
    );
    Ok(())
}

fn number<T: std::str::FromStr>(s: &str) -> Result<T> {
    s.parse().map_err(|_| format!("{s:?} isn't a number"))
}
