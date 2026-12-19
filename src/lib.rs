//! Inspect macOS deployment targets without executing the files.
//! The CLI is the supported interface. The Rust API is experimental.
#![forbid(unsafe_code)]

use object::macho::*;
use object::read::macho::{FatArch, MachHeader, MachOFatFile};
use object::Endianness;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::mem::size_of;
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A linked macOS binary in a thin file or universal container.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Slice {
    pub arch: String,
    pub minimum: Version,
    pub command: &'static str,
}

pub use object::macho::Version;

const MAX_COMMAND_BYTES: u32 = 16 * 1024 * 1024;

/// Return the macOS slices of one regular file. Unrelated formats, object
/// files and other Apple platforms return an empty list.
pub fn inspect(path: &Path) -> Result<Vec<Slice>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len < 4 {
        return Ok(Vec::new());
    }
    let magic = word(&mut file)?;
    if matches!(magic, FAT_MAGIC | FAT_MAGIC_64) {
        let count = word(&mut file)?;
        // Java class files start with the same magic and a class version.
        if magic == FAT_MAGIC
            && count & 0xffff >= 45
            && path.extension().is_some_and(|s| s == "class")
        {
            return Ok(Vec::new());
        }
        if !(1..=64).contains(&count) {
            return Err("invalid or unsupported universal slice count".into());
        }
        return if magic == FAT_MAGIC {
            universal::<FatArch32>(&mut file, len, count)
        } else {
            universal::<FatArch64>(&mut file, len, count)
        };
    }
    if matches!(magic, FAT_CIGAM | FAT_CIGAM_64) {
        return Err("byte-swapped universal headers are unsupported".into());
    }
    if !matches!(magic, MH_MAGIC | MH_CIGAM | MH_MAGIC_64 | MH_CIGAM_64) {
        return Ok(Vec::new());
    }
    Ok(thin(&mut file, 0, len, None)?.into_iter().collect())
}

fn word(file: &mut File) -> Result<u32> {
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}

fn universal<F: FatArch>(file: &mut File, len: u64, count: u32) -> Result<Vec<Slice>> {
    let mut table = vec![0; 8 + count as usize * size_of::<F>()];
    file.rewind()?;
    file.read_exact(&mut table)?;
    let fat = MachOFatFile::<F>::parse(table.as_slice())?;
    let mut ranges = Vec::new();
    let mut result = Vec::new();
    for arch in fat.arches() {
        let (start, size) = arch.file_range();
        let end = start.checked_add(size).ok_or("universal slice overflow")?;
        if start < table.len() as u64
            || end > len
            || size < 4
            || ranges.iter().any(|&(a, b)| start < b && a < end)
        {
            return Err("overlapping or out-of-bounds universal slice".into());
        }
        ranges.push((start, end));
        if let Some(slice) = thin(file, start, size, Some(arch.cputype()))? {
            result.push(slice);
        }
    }
    Ok(result)
}

fn thin(
    file: &mut File,
    offset: u64,
    size: u64,
    expected: Option<CpuType>,
) -> Result<Option<Slice>> {
    file.seek(SeekFrom::Start(offset))?;
    let magic = word(file)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut input = file.take(size);
    match magic {
        MH_MAGIC_64 | MH_CIGAM_64 => linked::<MachHeader64<Endianness>>(&mut input, expected),
        MH_MAGIC | MH_CIGAM => linked::<MachHeader32<Endianness>>(&mut input, expected),
        // A universal static library contains an ar archive for each architecture.
        _ if size >= 8 => {
            let mut signature = [0; 8];
            input.read_exact(&mut signature)?;
            if &signature == b"!<arch>\n" {
                return Ok(None);
            }
            Err("universal slice is not a Mach-O image or static archive".into())
        }
        _ => Err("universal slice is not a Mach-O image".into()),
    }
}

fn linked<H: MachHeader<Endian = Endianness>>(
    input: &mut impl Read,
    expected: Option<CpuType>,
) -> Result<Option<Slice>> {
    let mut bytes = vec![0; size_of::<H>()];
    input.read_exact(&mut bytes)?;
    let header = H::parse(bytes.as_slice(), 0)?;
    let endian = header.endian()?;
    let cpu = header.cputype(endian);
    if expected.is_some_and(|arch| arch != cpu) {
        return Err("universal slice CPU does not match its table entry".into());
    }
    if !matches!(header.filetype(endian), MH_EXECUTE | MH_DYLIB | MH_BUNDLE) {
        return Ok(None);
    }
    let arch = match cpu {
        CPU_TYPE_ARM64 => "arm64".to_owned(),
        CPU_TYPE_X86_64 => "x86_64".to_owned(),
        CPU_TYPE_X86 => "i386".to_owned(),
        CPU_TYPE_POWERPC => "ppc".to_owned(),
        CPU_TYPE_POWERPC64 => "ppc64".to_owned(),
        _ => format!("cpu-{:#x}", cpu.0),
    };
    let size = header.sizeofcmds(endian);
    if size > MAX_COMMAND_BYTES {
        return Err("load command table exceeds 16 MiB".into());
    }
    bytes.resize(size_of::<H>() + size as usize, 0);
    input.read_exact(&mut bytes[size_of::<H>()..])?;
    let header = H::parse(bytes.as_slice(), 0)?;
    let mut data = header.load_commands(endian, bytes.as_slice(), 0)?;
    let mut minimum = None;
    let mut other_platform = false;
    let mut consumed = 0;
    while let Some(cmd) = data.next()? {
        consumed += cmd.cmdsize();
        let (version, command) = match cmd.cmd() {
            LC_BUILD_VERSION => {
                let info = cmd.data::<BuildVersionCommand<Endianness>>()?;
                if 24 + 8 * u64::from(info.ntools.get(endian)) != u64::from(cmd.cmdsize()) {
                    return Err("invalid LC_BUILD_VERSION tool count".into());
                }
                if info.platform.get(endian) != PLATFORM_MACOS {
                    other_platform = true;
                    continue;
                }
                (info.minos.get(endian), "LC_BUILD_VERSION")
            }
            LC_VERSION_MIN_MACOSX => {
                let info = cmd.data::<VersionMinCommand<Endianness>>()?;
                (info.version.get(endian), "LC_VERSION_MIN_MACOSX")
            }
            LC_VERSION_MIN_IPHONEOS | LC_VERSION_MIN_TVOS | LC_VERSION_MIN_WATCHOS => {
                cmd.data::<VersionMinCommand<Endianness>>()?;
                other_platform = true;
                continue;
            }
            _ => continue,
        };
        if version.major() == 0 || minimum.replace((version, command)).is_some() {
            return Err("zero or repeated macOS deployment target".into());
        }
    }
    if consumed != size {
        return Err("load command count does not match its byte size".into());
    }
    match minimum {
        Some((minimum, command)) => Ok(Some(Slice {
            arch,
            minimum,
            command,
        })),
        None if other_platform => Ok(None),
        None => Err("linked Mach-O has no deployment target".into()),
    }
}
