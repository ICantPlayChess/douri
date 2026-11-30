//! UTAU voicebank metadata and offline rendering for Aria.
//!
//! `character.txt` provides voicebank metadata. `oto.ini` maps each note's phoneme alias
//! (or lyric) to a WAV and its timing. Both files support UTF-8 and Shift-JIS.
//! A configured UTAU resampler CLI renders each note; otherwise Aria previews the source
//! sample with pitch adjustment and looping. Native PSOLA is a planned fallback.
//!
//! Notes currently use fixed edge fades. `preutterance` extends the CLI render length, but
//! phrase stitching still needs to align sample lead-ins by `preutterance` and blend adjacent
//! samples using `overlap`.
use prowave_engine::AudioFile;
use std::collections::BTreeMap;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
pub const MAX_LYRIC_CHARS: usize = 20_000;
const MAX_PHRASE_SECONDS: f64 = 120.0;
const MAX_SAMPLE_SECONDS: f64 = 30.0;
const MAX_INI_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AriaPart {
    pub voicebank: Option<PathBuf>,
    pub legacy_lyrics: String,
    pub rendered: Option<u64>,
}

#[derive(Debug)]
pub struct AriaNote {
    pub start: f64,
    pub duration: f64,
    pub pitch: u8,
    pub velocity: u8,
    pub lyric: String,
    pub phoneme: String,
}

#[derive(Clone, Debug, Default)]
pub struct Resampler {
    pub executable: Option<PathBuf>,
    pub flags: String,
}

#[derive(Debug)]
struct Oto {
    wav: PathBuf,
    offset: f64,
    consonant: f64,
    cutoff: f64,
    preutterance: f64,
}

#[derive(Debug)]
pub struct Voicebank {
    pub name: String,
    pub author: String,
    pub image: Option<PathBuf>,
    aliases: BTreeMap<String, Oto>,
    revision: u64,
}

impl Voicebank {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let root = dir
            .canonicalize()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut bank = Self {
            name: root
                .file_name()
                .unwrap_or(root.as_os_str())
                .to_string_lossy()
                .into_owned(),
            author: String::new(),
            image: None,
            aliases: BTreeMap::new(),
            revision: 0,
        };
        let character = root.join("character.txt");
        match fs::symlink_metadata(&character) {
            Ok(meta) if meta.is_file() => {
                for line in read_text(&character)?.lines() {
                    let Some((key, value)) = line.split_once('=') else {
                        continue;
                    };
                    let value = value.trim();
                    match key.trim().to_ascii_lowercase().as_str() {
                        "name" if !value.is_empty() => bank.name = value.to_owned(),
                        "author" => bank.author = value.to_owned(),
                        "image" if !value.is_empty() => {
                            bank.image = relative_asset(value).map(|p| root.join(p))
                        }
                        _ => {}
                    }
                }
            }
            Ok(_) => return Err(format!("{} is not a regular file", character.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", character.display())),
        }

        let mut files = Vec::new();
        find_otos(&root, &mut files, 0).map_err(|e| format!("{}: {e}", root.display()))?;
        files.sort();
        let mut hash = DefaultHasher::new();
        root.hash(&mut hash);
        for ini in files {
            let text = read_text(&ini)?;
            ini.hash(&mut hash);
            text.hash(&mut hash);
            let parent = ini.parent().unwrap_or(&root);
            for (idx, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() || line.starts_with([';', '#']) {
                    continue;
                }
                match parse_oto(line, &root, parent) {
                    Ok((alias, oto)) => {
                        if let Ok(meta) = fs::metadata(&oto.wav) {
                            meta.len().hash(&mut hash);
                            meta.modified().ok().hash(&mut hash);
                        }
                        bank.aliases.entry(alias).or_insert(oto);
                    }
                    Err(message) => tracing::warn!("{}:{}: {message}", ini.display(), idx + 1),
                }
            }
        }
        if bank.aliases.is_empty() {
            return Err(format!("{}: no usable oto.ini entries", root.display()));
        }
        bank.revision = hash.finish();
        Ok(bank)
    }

    pub fn aliases(&self) -> impl ExactSizeIterator<Item = &str> {
        self.aliases.keys().map(String::as_str)
    }

    fn oto_for(&self, note: &AriaNote) -> Result<&Oto, String> {
        let alias = if note.phoneme.trim().is_empty() {
            note.lyric.trim()
        } else {
            note.phoneme.trim()
        };
        if alias.is_empty() {
            return self
                .aliases
                .get("a")
                .or_else(|| self.aliases.get("あ"))
                .ok_or_else(|| "set a phoneme alias for the note".to_owned());
        }
        self.aliases
            .get(alias)
            .ok_or_else(|| format!("unknown phoneme alias: {alias}"))
    }
}

fn read_text(path: &Path) -> Result<String, String> {
    let err = |e: io::Error| format!("{}: {e}", path.display());
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(err)?
        .take(MAX_INI_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() as u64 > MAX_INI_BYTES {
        return Err(format!("{}: metadata file is too large", path.display()));
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return Ok(utf8.to_owned());
    }
    encoding_rs::SHIFT_JIS
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(std::borrow::Cow::into_owned)
        .ok_or_else(|| format!("{}: expected UTF-8 or Shift-JIS", path.display()))
}

fn find_otos(dir: &Path, files: &mut Vec<PathBuf>, depth: usize) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() && depth < 8 {
            find_otos(&entry.path(), files, depth + 1)?;
        } else if kind.is_file() && entry.file_name().eq_ignore_ascii_case("oto.ini") {
            files.push(entry.path());
        }
    }
    Ok(())
}

fn relative_asset(text: &str) -> Option<PathBuf> {
    let path = PathBuf::from(text.replace('\\', "/"));
    (!path.as_os_str().is_empty()
        && !text.contains(':')
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)))
    .then_some(path)
}

fn parse_oto(line: &str, root: &Path, dir: &Path) -> Result<(String, Oto), String> {
    let (name, settings) = line.split_once('=').ok_or("expected a WAV and its alias")?;
    let wav = relative_asset(name.trim()).ok_or("expected a relative WAV path")?;
    let fallback = wav
        .file_stem()
        .ok_or("missing WAV name")?
        .to_string_lossy()
        .into_owned();
    let wav = dir
        .join(&wav)
        .canonicalize()
        .map_err(|e| format!("{name}: {e}"))?;
    if !wav.starts_with(root)
        || !wav.is_file()
        || !wav
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("wav"))
    {
        return Err(format!("{name}: expected a WAV inside the voicebank"));
    }
    let mut parts = settings.split(',').map(str::trim);
    let alias = parts
        .next()
        .filter(|s| !s.is_empty())
        .map_or(fallback, str::to_owned);
    let mut number = || match parts.next().filter(|x| !x.is_empty()) {
        None => Ok(0.0),
        Some(text) => text
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or("invalid oto.ini timing"),
    };
    let offset = number()?.max(0.0);
    let consonant = number()?.max(0.0);
    let cutoff = number()?;
    let preutterance = number()?.max(0.0);
    Ok((
        alias,
        Oto {
            wav,
            offset,
            consonant,
            cutoff,
            preutterance,
        },
    ))
}

pub fn fingerprint(bank: &Voicebank, resampler: &Resampler, line: &[AriaNote]) -> u64 {
    let mut hash = DefaultHasher::new();
    (1_u32, bank.revision, &resampler.executable).hash(&mut hash);
    if resampler.executable.is_some() {
        resampler.flags.hash(&mut hash);
    }
    for note in line {
        (
            note.start.to_bits(),
            note.duration.to_bits(),
            note.pitch,
            note.velocity,
            &note.lyric,
            &note.phoneme,
        )
            .hash(&mut hash);
    }
    hash.finish()
}

pub fn render(bank: &Voicebank, config: &Resampler, line: &[AriaNote]) -> Result<Vec<f32>, String> {
    let end = line
        .iter()
        .map(|n| n.start + n.duration)
        .fold(0.0, f64::max);
    if !(0.0 < end && end <= MAX_PHRASE_SECONDS) {
        return Err(format!(
            "render a phrase of at most {MAX_PHRASE_SECONDS} seconds"
        ));
    }
    let mut stereo = vec![0.0; (end * f64::from(RATE)).ceil() as usize * 2];
    let scratch = if config.executable.is_some() {
        Some(tempfile::tempdir().map_err(|e| e.to_string())?)
    } else {
        None
    };
    for (i, note) in line.iter().enumerate() {
        let oto = bank
            .oto_for(note)
            .map_err(|e| format!("note {}: {e}", i + 1))?;
        let (mono, rate, step, loop_from) = match (&config.executable, &scratch) {
            (Some(exe), Some(dir)) => {
                let out = dir.path().join(format!("{i}.wav"));
                run_resampler(exe, &config.flags, oto, note, &out)?;
                let (mono, rate) = read_mono(&out, note.duration + 1.0)?;
                fs::remove_file(out).map_err(|e| e.to_string())?;
                (mono, rate, 1.0, None)
            }
            _ => {
                let (mono, rate) = read_mono(&oto.wav, MAX_SAMPLE_SECONDS)?;
                let (mono, step, loop_from) = preview(mono, rate, oto, note.pitch)?;
                (mono, rate, step, Some(loop_from))
            }
        };
        let start = (note.start * f64::from(RATE)).round() as usize;
        let len = (note.duration * f64::from(RATE)).round() as usize;
        let end = (start + len).min(stereo.len() / 2);
        let advance = step * f64::from(rate) / f64::from(RATE);
        let gain = f32::from(note.velocity) / 127.0;
        for (k, frame) in stereo[start * 2..end * 2].chunks_exact_mut(2).enumerate() {
            let x = at_sample(&mono, k as f64 * advance, loop_from);
            let fade = k.min(end - start - 1 - k).min(192) as f32 / 192.0;
            frame.fill(x * gain * fade);
        }
    }
    Ok(stereo)
}

fn read_mono(path: &Path, limit: f64) -> Result<(Vec<f32>, u32), String> {
    let file = AudioFile::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !(8_000..=192_000).contains(&file.sample_rate) {
        return Err(format!(
            "{}: unsupported sample rate {}",
            path.display(),
            file.sample_rate
        ));
    }
    let stereo = file
        .read_stereo_up_to(limit, |_, _| true)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .ok_or("audio decode was cancelled")?;
    let mono: Vec<_> = stereo
        .chunks_exact(2)
        .map(|lr| 0.5 * (lr[0] + lr[1]))
        .collect();
    if mono.len() < 2 {
        return Err(format!("{}: empty sample", path.display()));
    }
    Ok((mono, file.sample_rate))
}

fn preview(
    mut mono: Vec<f32>,
    rate: u32,
    oto: &Oto,
    pitch: u8,
) -> Result<(Vec<f32>, f64, usize), String> {
    let frames = |ms: f64| (ms * f64::from(rate) / 1000.0).round() as usize;
    let start = frames(oto.offset);
    let end = if oto.cutoff < 0.0 {
        start.saturating_add(frames(-oto.cutoff)).min(mono.len())
    } else {
        mono.len().saturating_sub(frames(oto.cutoff))
    };
    if end.saturating_sub(start) < 2 {
        return Err(format!(
            "{}: empty range after oto.ini timing",
            oto.wav.display()
        ));
    }
    mono.truncate(end);
    mono.drain(..start);
    let sustain = frames(oto.consonant).min(mono.len() - 2);
    let steady = &mono[sustain..];
    let analysis = &steady[..steady.len().min(4096)];
    let target_hz = 440.0 * 2.0_f64.powf((f64::from(pitch) - 69.0) / 12.0);
    let step = prowave_engine::audio_cleanup::aubio_yin_fast_pitch(analysis, rate, 0.2)
        .map_or(1.0, |(hz, _)| (target_hz / f64::from(hz)).clamp(0.125, 8.0));
    Ok((mono, step, sustain))
}

fn at_sample(mono: &[f32], mut x: f64, loop_from: Option<usize>) -> f32 {
    let end = (mono.len() - 1) as f64;
    if let Some(start) = loop_from {
        let start = start as f64;
        let blend = (end - start).min(256.0) * 0.25;
        if x >= end {
            x = start + blend + (x - end) % (end - start - blend);
        }
        if x >= end - blend {
            let phase = ((x - end + blend) / blend) as f32;
            return linear(mono, x) * (1.0 - phase) + linear(mono, start + x - end + blend) * phase;
        }
    }
    if x < end {
        linear(mono, x)
    } else {
        0.0
    }
}

fn linear(mono: &[f32], x: f64) -> f32 {
    let i = (x as usize).min(mono.len() - 2);
    mono[i] + (mono[i + 1] - mono[i]) * (x - i as f64) as f32
}

fn run_resampler(
    exe: &Path,
    flags: &str,
    oto: &Oto,
    note: &AriaNote,
    out: &Path,
) -> Result<(), String> {
    if !exe.is_absolute()
        || (cfg!(windows)
            && !exe
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("exe")))
    {
        return Err("choose a local resampler executable".into());
    }
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let pitch = format!(
        "{}{}",
        NAMES[usize::from(note.pitch % 12)],
        i16::from(note.pitch / 12) - 1
    );
    let mut child = Command::new(exe)
        .arg(&oto.wav)
        .arg(out)
        .arg(pitch)
        .arg("100")
        .arg(flags)
        .arg(oto.offset.to_string())
        .arg(
            (note.duration * 1000.0 + oto.preutterance)
                .ceil()
                .to_string(),
        )
        .arg(oto.consonant.to_string())
        .arg(oto.cutoff.to_string())
        .args(["100", "0", "!120", "AA"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    let started = Instant::now();
    let error = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{}: {status}", exe.display())),
            Ok(None) if started.elapsed() < Duration::from_secs(30) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => break "resampler timed out".into(),
            Err(e) => break format!("cannot wait for resampler: {e}"),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(error)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn fixture(dir: &Path) {
        let stereo: Vec<f32> = (0..RATE / 8)
            .flat_map(|k| [0.3 * (std::f32::consts::TAU * k as f32 / 120.0).sin(); 2])
            .collect();
        prowave_engine::write_wav(&dir.join("a.wav"), &stereo, RATE).unwrap();
        fs::write(dir.join("oto.ini"), b"a.wav=a,0,20,-100,10,0\n").unwrap();
    }

    #[test]
    fn loads_shift_jis_character_and_nested_oto_with_utf8_support() {
        let dir = tempfile::tempdir().unwrap();
        let samples = dir.path().join("voice");
        fs::create_dir(&samples).unwrap();
        fixture(&samples);
        let (character, ..) =
            encoding_rs::SHIFT_JIS.encode("name=うた\nauthor=作者\nimage=portrait.png\n");
        fs::write(dir.path().join("character.txt"), character).unwrap();
        fs::write(samples.join("oto.ini"), "\u{feff}a.wav=あ,0,20,-100,10,0\n").unwrap();
        fs::copy(samples.join("a.wav"), dir.path().join("a.wav")).unwrap();
        let (oto, ..) = encoding_rs::SHIFT_JIS.encode("a.wav=い,0,20,-100,10,0\n");
        fs::write(dir.path().join("oto.ini"), oto).unwrap();
        let bank = Voicebank::load(dir.path()).unwrap();
        assert_eq!((bank.name.as_str(), bank.author.as_str()), ("うた", "作者"));
        assert!(bank
            .image
            .as_deref()
            .is_some_and(|image| image.ends_with("portrait.png")));
        assert_eq!(bank.aliases().collect::<Vec<_>>(), ["あ", "い"]);
    }

    #[test]
    fn previews_alias_audio_at_note_time_and_rejects_missing_aliases() {
        let dir = tempfile::tempdir().unwrap();
        fixture(dir.path());
        let bank = Voicebank::load(dir.path()).unwrap();
        let mut line = [AriaNote {
            start: 0.1,
            duration: 0.3,
            pitch: 69,
            velocity: 95,
            lyric: "not an alias".into(),
            phoneme: "a".into(),
        }];
        let output = render(&bank, &Resampler::default(), &line).unwrap();
        assert!(output[..9600].iter().all(|x| *x == 0.0));
        assert!(
            output[24000..].iter().any(|x| x.abs() > 0.1),
            "preview sustains past the WAV"
        );
        line[0].phoneme.clear();
        assert!(render(&bank, &Resampler::default(), &line)
            .unwrap_err()
            .contains("unknown phoneme alias"));
    }

    #[cfg(unix)]
    #[test]
    fn a_selected_resampler_gets_the_note_and_flags_and_produces_audio() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        fixture(dir.path());
        let executable = dir.path().join("test resampler");
        fs::write(
            &executable,
            b"#!/bin/sh\n[ \"$3\" = A4 ] && [ \"$5\" = 'g-4 B20' ] && cp \"$1\" \"$2\"\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let bank = Voicebank::load(dir.path()).unwrap();
        let audio = render(
            &bank,
            &Resampler {
                executable: Some(executable),
                flags: "g-4 B20".into(),
            },
            &[AriaNote {
                start: 0.0,
                duration: 0.1,
                pitch: 69,
                velocity: 127,
                lyric: "a".into(),
                phoneme: String::new(),
            }],
        )
        .unwrap();
        assert!(audio.iter().any(|x| x.abs() > 0.1));
    }
}
