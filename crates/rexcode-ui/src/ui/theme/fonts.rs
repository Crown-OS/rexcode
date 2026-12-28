//! The installed font families, read from the OpenType files themselves. Only
//! the table directory and the `name` and `post` tables are read.

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Deep enough for any font tree, and ends symbolic link loops.
const MAX_DEPTH: usize = 8;
/// Larger `name` tables are not believed.
const MAX_NAME_TABLE: u32 = 1 << 20;
const MAX_COLLECTION: u32 = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Family {
    pub name: String,
    pub monospace: bool,
}

/// Where fonts are installed for the system and the user.
pub(super) fn system_directories() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    [
        Some(PathBuf::from("/usr/share/fonts")),
        Some(PathBuf::from("/usr/local/share/fonts")),
        data.map(|data| data.join("fonts")),
        home.map(|home| home.join(".fonts")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The families below `directories`, sorted by name. Unreadable and damaged
/// files are skipped.
pub(super) fn scan(directories: &[PathBuf]) -> Vec<Family> {
    let mut found = BTreeMap::new();
    let mut remaining = 32_768;
    for directory in directories {
        walk(directory, 0, &mut found, &mut remaining);
    }
    found
        .into_iter()
        .map(|(name, monospace)| Family { name, monospace })
        .collect()
}

fn walk(directory: &Path, depth: usize, found: &mut BTreeMap<String, bool>, remaining: &mut usize) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if *remaining == 0 {
            break;
        }
        *remaining -= 1;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if depth < MAX_DEPTH {
                walk(&path, depth + 1, found, remaining);
            }
        } else if kind.is_file() && is_font(&path) {
            // A damaged file only loses its own families.
            let _ = File::open(&path).and_then(|mut file| read_file(&mut file, found));
        }
    }
}

fn is_font(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["ttf", "otf", "ttc", "otc"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

fn bytes_at(file: &mut File, offset: u32, length: usize) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset.into()))?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let slice = bytes.get(at..at.checked_add(2)?)?;
    slice.try_into().ok().map(u16::from_be_bytes)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at.checked_add(4)?)?;
    slice.try_into().ok().map(u32::from_be_bytes)
}

/// Reads one font, or every font of a collection.
fn read_file(file: &mut File, found: &mut BTreeMap<String, bool>) -> io::Result<()> {
    let header = bytes_at(file, 0, 12)?;
    if !header.starts_with(b"ttcf") {
        return read_face(file, 0, found);
    }
    let count = u32_at(&header, 8).unwrap_or(0).min(MAX_COLLECTION);
    let offsets = bytes_at(file, 12, count as usize * 4)?;
    for index in 0..count as usize {
        if let Some(offset) = u32_at(&offsets, index * 4) {
            read_face(file, offset, found)?;
        }
    }
    Ok(())
}

fn read_face(file: &mut File, start: u32, found: &mut BTreeMap<String, bool>) -> io::Result<()> {
    let header = bytes_at(file, start, 12)?;
    let count = usize::from(u16_at(&header, 4).unwrap_or(0));
    let Some(records) = start.checked_add(12) else {
        return Ok(());
    };
    let directory = bytes_at(file, records, count * 16)?;
    let table = |tag: &[u8]| {
        let record = directory
            .as_chunks::<16>()
            .0
            .iter()
            .find(|r| r.starts_with(tag))?;
        Some((u32_at(record, 8)?, u32_at(record, 12)?))
    };
    let Some((offset, length)) = table(b"name") else {
        return Ok(());
    };
    if length > MAX_NAME_TABLE {
        return Ok(());
    }
    let names = bytes_at(file, offset, length as usize)?;
    let monospace = match table(b"post") {
        Some((offset, length)) if length >= 16 => {
            u32_at(&bytes_at(file, offset, 16)?, 12).is_some_and(|fixed| fixed != 0)
        }
        _ => false,
    };
    if let Some(name) = family_name(&names) {
        *found.entry(name).or_default() |= monospace;
    }
    Ok(())
}

/// The typographic family (name 16) if there is one, else the family (name 1),
/// in US English where the font offers it.
fn family_name(table: &[u8]) -> Option<String> {
    let count = usize::from(u16_at(table, 2)?);
    let strings = usize::from(u16_at(table, 4)?);
    (0..count)
        .filter_map(|index| {
            let record = table.get(6 + index * 12..18 + index * 12)?;
            let field = |at| u16_at(record, at);
            let (platform, language, id) = (field(0)?, field(4)?, field(6)?);
            let typographic = match id {
                16 => true,
                1 => false,
                _ => return None,
            };
            let start = strings + usize::from(field(10)?);
            let raw = table.get(start..start + usize::from(field(8)?))?;
            let name = match platform {
                0 | 3 => {
                    let units = raw
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
                    char::decode_utf16(units)
                        .collect::<Result<String, _>>()
                        .ok()?
                }
                // Mac Roman, taken only where it agrees with ASCII.
                1 if raw.is_ascii() => String::from_utf8(raw.to_vec()).ok()?,
                _ => return None,
            };
            let usable =
                !name.is_empty() && !name.starts_with('.') && !name.chars().any(char::is_control);
            let english = platform == 3 && language == 0x409;
            usable.then_some(((typographic, english), name))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, name)| name)
}
