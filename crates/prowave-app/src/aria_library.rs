//! Managed, local UTAU voicebanks and resampler preferences.

use crate::aria_voice::{Resampler, Voicebank};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

const INDEX: &str = "banks.json";
const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 12;
const MAX_CONTENTS: u64 = 8 * 1024 * 1024 * 1024;

#[derive(Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub bank: Option<PathBuf>,
    pub resampler: Resampler,
}

pub(super) fn load_preferences(config: &Path) -> Result<Preferences, String> {
    let data = match fs::read(config.join("aria.json")) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(e) => return Err(e.to_string()),
    };
    serde_json::from_slice(&data).map_err(|e| e.to_string())
}

pub(super) fn save_preferences(config: &Path, value: &Preferences) -> Result<(), String> {
    fs::create_dir_all(config).map_err(|e| e.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(config).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(&mut temp, value).map_err(|e| e.to_string())?;
    temp.flush().map_err(|e| e.to_string())?;
    temp.persist(config.join("aria.json"))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn installed(config: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let entries = match fs::read_dir(config.join("aria-voicebanks")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut paths = BTreeSet::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_name().to_string_lossy().starts_with("bank-")
            || !entry.file_type().map_err(|e| e.to_string())?.is_dir()
        {
            continue;
        }
        let dir = entry.path();
        let bytes = fs::read(dir.join(INDEX)).map_err(|e| format!("{}: {e}", dir.display()))?;
        let roots: Vec<PathBuf> =
            serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", dir.display()))?;
        for root in roots {
            if root.as_os_str().is_empty()
                || !root.components().all(|p| matches!(p, Component::Normal(_)))
            {
                return Err(format!("invalid voicebank index in {}", dir.display()));
            }
            paths.insert(dir.join(root));
        }
    }
    Ok(paths)
}

pub(super) fn is_archive(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("uar"))
}

pub(super) fn install(config: &Path, source: &Path) -> Result<Vec<PathBuf>, String> {
    let library = config.join("aria-voicebanks");
    fs::create_dir_all(&library).map_err(|e| e.to_string())?;
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let library_real = library.canonicalize().map_err(|e| e.to_string())?;
    if source.starts_with(&library_real) {
        return installed(config)?
            .into_iter()
            .find(|p| p.canonicalize().is_ok_and(|p| p == source))
            .map(|p| vec![p])
            .ok_or_else(|| "select the root of an installed voicebank".into());
    }
    if library_real.starts_with(&source) {
        return Err("cannot import a folder that contains the voicebank library".into());
    }
    let staging = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(&library)
        .map_err(|e| e.to_string())?;
    let name = if source.is_dir() {
        source.file_name()
    } else {
        source.file_stem()
    };
    let name = name
        .and_then(|v| v.to_str())
        .filter(|v| *v != INDEX)
        .filter(|v| archive_path(v).is_some_and(|p| p.components().count() == 1))
        .unwrap_or("Voicebank");
    let data = staging.path().join(name);
    fs::create_dir(&data).map_err(|e| e.to_string())?;
    let mut contents = Budget::default();
    if source.is_dir() {
        copy_folder(&source, &data, 0, &mut contents)?;
    } else if is_archive(&source) {
        expand_archive(&source, &data, &mut contents)?;
    } else {
        return Err("expected a folder, ZIP or UAR voicebank".into());
    }
    let mut roots = Vec::new();
    character_roots(&data, &mut roots)?;
    if roots.is_empty() {
        if let Some(single) = sole_subfolder(&data)? {
            roots.push(single);
        } else {
            roots.push(data);
        }
    }
    roots.sort();
    let mut relative = Vec::with_capacity(roots.len());
    for root in roots {
        Voicebank::load(&root)?;
        relative.push(
            root.strip_prefix(staging.path())
                .map_err(|e| e.to_string())?
                .to_path_buf(),
        );
    }
    let index = File::create(staging.path().join(INDEX)).map_err(|e| e.to_string())?;
    serde_json::to_writer(index, &relative).map_err(|e| e.to_string())?;
    let suffix = staging
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix(".install-"))
        .ok_or("invalid staging directory name")?;
    let dest = library.join(format!("bank-{suffix}"));
    fs::rename(staging.path(), &dest).map_err(|e| e.to_string())?;
    Ok(relative.iter().map(|root| dest.join(root)).collect())
}

fn character_roots(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if ["character.txt", "character.yaml"]
        .iter()
        .any(|name| dir.join(name).is_file())
    {
        out.push(dir.to_path_buf());
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            character_roots(&entry.path(), out)?;
        }
    }
    Ok(())
}

fn sole_subfolder(dir: &Path) -> Result<Option<PathBuf>, String> {
    let mut entries = fs::read_dir(dir).map_err(|e| e.to_string())?;
    let Some(entry) = entries.next().transpose().map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if entries
        .next()
        .transpose()
        .map_err(|e| e.to_string())?
        .is_none()
        && entry.file_type().map_err(|e| e.to_string())?.is_dir()
    {
        Ok(Some(
            sole_subfolder(&entry.path())?.unwrap_or_else(|| entry.path()),
        ))
    } else {
        Ok(None)
    }
}

struct Budget {
    entries: usize,
    bytes_left: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            entries: 0,
            bytes_left: MAX_CONTENTS,
        }
    }
}

impl Budget {
    fn entry(&mut self) -> Result<(), String> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err("voicebank contains too many files".into());
        }
        Ok(())
    }

    fn write(&mut self, input: impl Read, size: u64, path: &Path) -> Result<(), String> {
        if size > self.bytes_left {
            return Err("voicebank exceeds the 8 GiB import limit".into());
        }
        let parent = path.parent().ok_or("empty output path")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let mut out = File::create_new(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let count = io::copy(&mut input.take(size + 1), &mut out).map_err(|e| e.to_string())?;
        if count != size {
            return Err(format!("{}: unexpected size", path.display()));
        }
        self.bytes_left -= count;
        Ok(())
    }
}

fn copy_folder(
    source: &Path,
    dest: &Path,
    depth: usize,
    contents: &mut Budget,
) -> Result<(), String> {
    if depth >= MAX_DEPTH {
        return Err("voicebank folders are nested too deeply".into());
    }
    for entry in fs::read_dir(source).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        contents.entry()?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        let target = dest.join(entry.file_name());
        if kind.is_dir() {
            fs::create_dir(&target).map_err(|e| e.to_string())?;
            copy_folder(&entry.path(), &target, depth + 1, contents)?;
        } else if kind.is_file() {
            let file = File::open(entry.path()).map_err(|e| e.to_string())?;
            let size = file.metadata().map_err(|e| e.to_string())?.len();
            contents.write(file, size, &target)?;
        } else {
            return Err(format!(
                "{}: expected a regular file or folder",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

fn archive_path(name: &str) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    if name.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in name.split('/').filter(|s| !s.is_empty() && *s != ".") {
        if part == ".."
            || part.ends_with(['.', ' '])
            || part.contains([':', '<', '>', '"', '|', '?', '*'])
            || part.chars().any(char::is_control)
        {
            return None;
        }
        let stem = part.split('.').next()?.to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix)
                    .is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit()))
            })
        {
            return None;
        }
        out.push(part);
    }
    (out.components().count() <= MAX_DEPTH).then_some(out)
}

fn expand_archive(source: &Path, dest: &Path, contents: &mut Budget) -> Result<(), String> {
    let mut input = BufReader::new(File::open(source).map_err(|e| e.to_string())?);
    if input
        .fill_buf()
        .map_err(|e| e.to_string())?
        .starts_with(b"Rar!\x1a\x07")
    {
        return expand_rar(source, dest, contents);
    }
    let mut zip =
        zip::ZipArchive::new(input).map_err(|e| format!("cannot read ZIP or UAR: {e}"))?;
    for i in 0..zip.len() {
        contents.entry()?;
        let entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name_raw();
        let decoded = if let Ok(utf8) = std::str::from_utf8(name) {
            std::borrow::Cow::Borrowed(utf8)
        } else if let Some(japanese) =
            encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(name)
        {
            japanese
        } else {
            entry.name().map_err(|e| e.to_string())?
        };
        let path = archive_path(&decoded).ok_or("invalid path in voicebank archive")?;
        let target = dest.join(path);
        if entry.is_dir() {
            fs::create_dir_all(target).map_err(|e| e.to_string())?;
        } else if entry.is_file() && target != dest {
            let size = entry.size();
            contents.write(entry, size, &target)?;
        } else {
            return Err("voicebank archives must contain only regular files and folders".into());
        }
    }
    Ok(())
}

fn archive_reader() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let candidates = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("tar.exe"))
        .into_iter();
    #[cfg(target_os = "macos")]
    let candidates = ["/usr/bin/tar"].into_iter().map(PathBuf::from);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let candidates = ["/usr/bin/bsdtar", "/usr/local/bin/bsdtar"]
        .into_iter()
        .map(PathBuf::from);
    candidates.into_iter().find(|path| path.is_file())
}

fn expand_rar(source: &Path, dest: &Path, contents: &mut Budget) -> Result<(), String> {
    let reader = archive_reader()
        .ok_or("RAR-based UAR requires the system BSD tar reader; a ZIP needs no extra tools")?;
    let mut input_arg = std::ffi::OsString::from("@");
    input_arg.push(source);
    // Read the archive as a stream. Only Dōri creates filesystem entries.
    let mut child = Command::new(reader)
        .args(["-cf", "-"])
        .arg(input_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let result: Result<(), String> = (|| {
        let mut stream = tar::Archive::new(child.stdout.take().ok_or("no archive stream")?);
        for item in stream.entries().map_err(|e| e.to_string())? {
            contents.entry()?;
            let entry = item.map_err(|e| e.to_string())?;
            let name = entry.path().map_err(|e| e.to_string())?;
            let name = name.to_str().ok_or("invalid archive filename encoding")?;
            let path = archive_path(name).ok_or("invalid path in voicebank archive")?;
            let target = dest.join(path);
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                fs::create_dir_all(target).map_err(|e| e.to_string())?;
            } else if kind.is_file() && target != dest {
                let size = entry.size();
                contents.write(entry, size, &target)?;
            } else {
                return Err(
                    "voicebank archives must contain only regular files and folders".into(),
                );
            }
        }
        // libarchive may write padding after the logical end of the TAR stream.
        io::copy(&mut stream.into_inner(), &mut io::sink()).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    result?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cannot read this UAR archive ({status})"))
    }
}

pub(super) fn resampler_path(path: &Path) -> Result<PathBuf, String> {
    let real = path.canonicalize().map_err(|e| e.to_string())?;
    let meta = real.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("select a resampler executable file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err("the resampler file is not executable".into());
        }
    }
    #[cfg(windows)]
    if !real
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err("select a resampler .exe file".into());
    }
    Ok(real)
}

pub(super) fn discover_resamplers(config: &Path) -> Vec<PathBuf> {
    let mut paths = BTreeSet::new();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(config.join("aria-resamplers")).chain(std::env::split_paths(&path));
    for dir in dirs.filter(|dir| dir.is_absolute()) {
        for name in ["resampler", "utau-resampler", "worldline", "doppeltler"] {
            let candidate = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            if let Ok(path) = resampler_path(&candidate) {
                paths.insert(path);
            }
        }
    }
    paths.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_and_nested_uar_remain_available_after_the_source_is_gone() {
        let config = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let bank = source.path().join("Studio");
        fs::create_dir(&bank).unwrap();
        crate::aria_voice::tests::fixture(&bank);
        fs::write(
            bank.join("character.txt"),
            "name=Studio Voice\nversion=2.1\n",
        )
        .unwrap();
        let path = source.path().join("studio.uar");
        let mut archive = zip::ZipWriter::new(File::create(&path).unwrap());
        for name in ["character.txt", "oto.ini", "a.wav"] {
            archive
                .start_file(
                    format!("Singer/{name}"),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive
                .write_all(&fs::read(bank.join(name)).unwrap())
                .unwrap();
        }
        archive.finish().unwrap();
        let folder = install(config.path(), &bank).unwrap();
        let zipped = install(config.path(), &path).unwrap();
        let prefs = Preferences {
            bank: zipped.first().cloned(),
            ..Preferences::default()
        };
        save_preferences(config.path(), &prefs).unwrap();
        drop(source);
        let all = installed(config.path()).unwrap();
        assert_eq!(all, folder.into_iter().chain(zipped).collect());
        assert_eq!(load_preferences(config.path()).unwrap().bank, prefs.bank);
        for bank in all {
            let bank = Voicebank::load(&bank).unwrap();
            assert_eq!(bank.name, "Studio Voice");
            assert_eq!(bank.version, "2.1");
            assert!(bank.aliases().len() > 0);
        }
    }

    #[test]
    fn an_invalid_install_cannot_appear_on_the_shelf() {
        let config = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        fs::write(source.path().join("character.txt"), "name=Missing samples").unwrap();
        assert!(install(config.path(), source.path()).is_err());
        assert!(installed(config.path()).unwrap().is_empty());
        assert_eq!(
            fs::read_dir(config.path().join("aria-voicebanks"))
                .unwrap()
                .count(),
            0
        );
    }
}
