#![forbid(unsafe_code)]

use macos_floor::{inspect, Slice, Version};
use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const HELP: &str = "Inspect the macOS deployment targets in a binary or directory.

Usage: macos-floor [--target VERSION] [--arch arm64|x86_64] [--json] PATH

  --target 13.0   Fail if any selected slice declares a newer minimum
  --arch arm64    Only check this CPU family (default: all)
  --json          Print a JSON report for CI
  --version       Print the tool version
  -h, --help      Show this message

Exit 0 for a complete report, 1 for a target violation, 2 for an
incomplete scan, no matching macOS binaries or invalid arguments.";

#[derive(Default)]
struct Options {
    target: Option<Version>,
    arch: Option<String>,
    json: bool,
    path: PathBuf,
}

fn version(input: &str) -> Option<Version> {
    if input
        .split('.')
        .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut fields = input.split('.');
    let major = fields.next()?.parse().ok()?;
    let minor = fields.next().unwrap_or("0").parse().ok()?;
    let patch = fields.next().unwrap_or("0").parse().ok()?;
    (major > 0 && fields.next().is_none()).then(|| Version::new(major, minor, patch))
}

fn options(args: Vec<OsString>) -> Result<Options, &'static str> {
    let mut opts = Options::default();
    let mut args = args.into_iter();
    let mut positional = false;
    while let Some(arg) = args.next() {
        if !positional {
            match arg.to_str() {
                Some("--") => {
                    positional = true;
                    continue;
                }
                Some("--target") if opts.target.is_none() => {
                    opts.target = Some(
                        args.next()
                            .as_deref()
                            .and_then(|v| v.to_str())
                            .and_then(version)
                            .ok_or("expected a version like 13, 13.0 or 13.0.1")?,
                    );
                    continue;
                }
                Some("--arch") if opts.arch.is_none() => {
                    match args.next().as_deref().and_then(|a| a.to_str()) {
                        Some(a @ ("arm64" | "x86_64")) => opts.arch = Some(a.to_owned()),
                        _ => return Err("expected arm64 or x86_64 after --arch"),
                    };
                    continue;
                }
                Some("--json") if !opts.json => {
                    opts.json = true;
                    continue;
                }
                Some(s) if s.starts_with('-') => return Err("unknown or repeated option"),
                _ => {}
            }
        }
        if arg.is_empty() || !opts.path.as_os_str().is_empty() {
            return Err("expected one file or directory");
        }
        opts.path = arg.into();
    }
    if opts.path.as_os_str().is_empty() {
        return Err("missing file or directory");
    }
    Ok(opts)
}

#[derive(Default)]
struct Scan {
    slices: Vec<(String, Slice)>,
    errors: Vec<String>,
    skipped_links: usize,
}

fn label(path: &Path, root: &Path) -> String {
    let rel = path
        .strip_prefix(root)
        .ok()
        .filter(|p| !p.as_os_str().is_empty());
    let path = rel.unwrap_or_else(|| path.file_name().map_or(path, Path::new));
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Include directory junctions, which can point back inside the tree.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn scan(opts: &Options) -> Scan {
    let mut result = Scan::default();
    let mut paths = vec![opts.path.clone()];
    while let Some(path) = paths.pop() {
        let name = label(&path, &opts.path);
        let mut visit = || -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let ty = fs::symlink_metadata(&path)?;
            if is_link(&ty) {
                result.skipped_links += 1;
            } else if ty.is_dir() {
                for child in fs::read_dir(&path)? {
                    paths.push(child?.path());
                }
            } else if ty.is_file() {
                for slice in inspect(&path)? {
                    if opts.arch.as_ref().is_none_or(|a| a == &slice.arch) {
                        result.slices.push((name.clone(), slice));
                    }
                }
            }
            Ok(())
        };
        if let Err(e) = visit() {
            result.errors.push(format!("{name}: {e}"));
        }
    }
    result
        .slices
        .sort_by(|a, b| (&a.0, &a.1.arch).cmp(&(&b.0, &b.1.arch)));
    if result.slices.is_empty() && result.errors.is_empty() {
        result
            .errors
            .push("no matching macOS executable, library or plug-in found".into());
    }
    result.errors.sort();
    result
}

fn report(opts: &Options) -> u8 {
    let result = scan(opts);
    let exceeds = |slice: &Slice| opts.target.is_some_and(|limit| slice.minimum > limit);
    let hits = result.slices.iter().filter(|(_, s)| exceeds(s)).count();
    let (verdict, exit) = if !result.errors.is_empty() {
        ("incomplete", 2)
    } else if hits > 0 {
        ("exceeds", 1)
    } else {
        ("ok", 0)
    };
    if opts.json {
        let slices: Vec<_> = result
            .slices
            .iter()
            .map(|(path, s)| {
                json!({
                    "path":path,"arch":s.arch,"minimum":s.minimum.to_string(),
                    "command":s.command,"exceeds":exceeds(s)
                })
            })
            .collect();
        println!(
            "{}",
            json!({
                "schemaVersion":1,"target":opts.target.map(|v|v.to_string()),"arch":opts.arch,
                "slices":slices,"errors":result.errors,"skippedLinks":result.skipped_links,
                "verdict":verdict,"exitCode":exit
            })
        );
    } else {
        for (path, s) in &result.slices {
            let status = if exceeds(s) {
                "HIGH"
            } else if opts.target.is_some() {
                "  ok"
            } else {
                "    "
            };
            println!(
                "{status}  {:<7}  macOS {:<8}  {:?}",
                s.arch,
                s.minimum.to_string(),
                path
            );
        }
        for err in result.errors {
            eprintln!("Cannot check {err:?}");
        }
        let target = opts
            .target
            .map(|v| format!(", {hits} above macOS {v}"))
            .unwrap_or_default();
        println!(
            "{verdict} ({} slices{target}, {} symlinks skipped)",
            result.slices.len(),
            result.skipped_links
        );
    }
    exit
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 {
        if args[0] == "--help" || args[0] == "-h" {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        if args[0] == "--version" {
            println!("macos-floor {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
    }
    match options(args) {
        Ok(opts) => ExitCode::from(report(&opts)),
        Err(err) => {
            eprintln!("macos-floor: {err}\n\n{HELP}");
            ExitCode::from(2)
        }
    }
}
