//! Folder kit loading adapted from the upstream Drum Shelf. No UI or engine state is touched.

use crate::drum_kit::{check_sample, DrumsUse};
use prowave_engine::drum_machine::{PadKind, PADS};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

const MAX_DEPTH: usize = 8;
const MAX_SAMPLES: usize = 6000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Kick,
    Rim,
    Snare,
    Clap,
    LowTom,
    MidTom,
    HighTom,
    ClosedHat,
    OpenHat,
    Crash,
    Ride,
    Percussion,
    Other,
    Loop,
}

use Role::*;

const PAD_ROLES: [Role; PADS] = [
    Kick, Rim, Snare, Clap, Snare, LowTom, ClosedHat, LowTom, ClosedHat, MidTom, OpenHat, MidTom,
    HighTom, Crash, HighTom, Ride,
];

fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut previous = None::<char>;
    for c in name.chars() {
        let boundary = previous.is_some_and(|p| {
            p.is_ascii_digit() != c.is_ascii_digit() || (p.is_lowercase() && c.is_uppercase())
        });
        if (!c.is_alphanumeric() || boundary) && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        previous = c.is_alphanumeric().then_some(c);
        if previous.is_some() {
            word.extend(c.to_lowercase());
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn classify(words: &[String]) -> Option<Role> {
    let has = |names: &[&str]| words.iter().any(|w| names.contains(&w.as_str()));
    Some(
        if has(&["oh", "ohh", "ohat", "ophat", "openhat", "openhihat"])
            || (has(&["open", "opn"]) && has(&["hat", "hats", "hh", "hihat", "hihats"]))
        {
            OpenHat
        } else if has(&[
            "hat",
            "hats",
            "hh",
            "ch",
            "chh",
            "chhat",
            "closedhat",
            "hihat",
            "hihats",
            "closedhihat",
        ]) {
            ClosedHat
        } else if has(&["kick", "kicks", "bd", "kd", "bassdrum", "subkick"]) {
            Kick
        } else if has(&["snare", "snares", "sd", "sn", "snaredrum"]) {
            Snare
        } else if has(&["clap", "claps", "handclap", "cp"]) {
            Clap
        } else if has(&["rim", "rims", "rimshot", "rs", "sidestick"]) {
            Rim
        } else if has(&["lt", "ft", "lowtom"]) || (has(&["low", "floor"]) && has(&["tom", "toms"]))
        {
            LowTom
        } else if has(&["ht", "hightom"]) || (has(&["high"]) && has(&["tom", "toms"])) {
            HighTom
        } else if has(&["tom", "toms", "midtom", "mt"]) {
            MidTom
        } else if has(&["ride", "rides", "rd"]) {
            Ride
        } else if has(&["crash", "crashes", "cymbal", "cymbals", "cr", "cy"]) {
            Crash
        } else if has(&[
            "perc",
            "percussion",
            "shaker",
            "shakers",
            "cowbell",
            "conga",
            "bongo",
        ]) {
            Percussion
        } else {
            return None;
        },
    )
}

fn role(root: &Path, path: &Path) -> Role {
    let base = root.parent().unwrap_or(root);
    let folders = path.parent().and_then(|p| p.strip_prefix(base).ok());
    let filename = words(&path.file_stem().unwrap_or_default().to_string_lossy());
    let folders: Vec<_> = folders
        .into_iter()
        .flat_map(Path::iter)
        .rev()
        .map(|part| words(&part.to_string_lossy()))
        .collect();
    if std::iter::once(&filename)
        .chain(&folders)
        .flatten()
        .any(|w| {
            matches!(
                w.as_str(),
                "loop"
                    | "loops"
                    | "bpm"
                    | "break"
                    | "breaks"
                    | "groove"
                    | "grooves"
                    | "fill"
                    | "fills"
            ) || w.ends_with("loop")
        })
    {
        return Loop;
    }
    classify(&filename)
        .or_else(|| folders.iter().find_map(|name| classify(name)))
        .unwrap_or(Other)
}

fn natural_cmp(a: &str, b: &str) -> Ordering {
    fn digits(bytes: &[u8]) -> (&[u8], &[u8]) {
        let end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        let first = bytes[..end].iter().take_while(|&&b| b == b'0').count();
        (&bytes[first..end], &bytes[end..])
    }
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    while let (Some(&l), Some(&r)) = (x.first(), y.first()) {
        let order = if l.is_ascii_digit() && r.is_ascii_digit() {
            let (ld, left) = digits(x);
            let (rd, right) = digits(y);
            (x, y) = (left, right);
            ld.len().cmp(&rd.len()).then_with(|| ld.cmp(rd))
        } else {
            (x, y) = (&x[1..], &y[1..]);
            l.to_ascii_lowercase().cmp(&r.to_ascii_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    x.len().cmp(&y.len()).then_with(|| a.cmp(b))
}

fn stand_ins(role: Role) -> &'static [Role] {
    match role {
        Rim => &[Percussion],
        Clap => &[Snare, Rim],
        OpenHat => &[ClosedHat],
        LowTom => &[MidTom, HighTom],
        MidTom => &[LowTom, HighTom],
        HighTom => &[MidTom, LowTom],
        Crash => &[Ride],
        Ride => &[Crash],
        _ => &[],
    }
}

/// Assigns the folder's usable one-shots to the existing kit. Unassigned pads stay as they are.
pub(crate) fn load(root: &Path, mut kit: DrumsUse) -> Result<DrumsUse, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut candidates = Vec::new();
    let mut pending = vec![(root.clone(), 0)];
    while let Some((dir, depth)) = pending.pop() {
        let io_error = |e| format!("{}: {e}", dir.display());
        for entry in std::fs::read_dir(&dir).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let kind = entry.file_type().map_err(io_error)?;
            let path = entry.path();
            if kind.is_dir() && depth < MAX_DEPTH {
                pending.push((path, depth + 1));
            } else if kind.is_file() && crate::import::is_audio_path(&path) {
                let kind = role(&root, &path);
                if kind == Loop {
                    continue;
                }
                if candidates.len() == MAX_SAMPLES {
                    return Err(format!("more than {MAX_SAMPLES} candidate drum samples"));
                }
                let name = path
                    .strip_prefix(&root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                candidates.push((name, kind, Some(path)));
            }
        }
    }
    candidates.sort_by(|(a, ..), (b, ..)| natural_cmp(a, b));

    let mut first_error = None;
    let mut take = |role: Role| {
        candidates.iter_mut().find_map(|(_, kind, sample)| {
            if *kind != role {
                return None;
            }
            let path = sample.take()?;
            match check_sample(&path) {
                Ok(()) => Some(path),
                Err(e) => {
                    tracing::warn!("drum kit: {e}");
                    first_error.get_or_insert(e);
                    None
                }
            }
        })
    };
    let mut paths = PAD_ROLES.map(&mut take);
    for (i, role) in PAD_ROLES.into_iter().enumerate() {
        if paths[i].is_none() && !PAD_ROLES[..i].contains(&role) {
            paths[i] = stand_ins(role).iter().find_map(|&r| take(r));
        }
    }
    let mut placed = 0;
    for (i, path) in paths.iter_mut().enumerate() {
        if path.is_none() {
            *path = take(Percussion).or_else(|| take(Other));
        }
        if let Some(path) = path.take() {
            let choke = u8::from(matches!(PAD_ROLES[i], ClosedHat | OpenHat));
            kit.pads[i].settings = PadKind::Sample.settings();
            kit.pads[i].settings.choke = choke;
            kit.pads[i].sample = Some(path);
            placed += 1;
        }
    }
    if placed == 0 {
        return Err(first_error.unwrap_or_else(|| "no usable one-shot audio files".into()));
    }
    Ok(kit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_one_shots_in_natural_order_and_keeps_unassigned_pads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["Kicks", "Hats", "Loops"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        for name in [
            "Kicks/Hit 10.wav",
            "Kicks/Hit 2.WAV",
            "Hats/ClosedHiHat.wav",
            "Hats/OH.wav",
            "Loops/Clap.wav",
            "Snare 2.wav",
        ] {
            prowave_engine::write_wav(&root.join(name), &[0.2; 256], 48_000).unwrap();
        }
        std::fs::write(root.join("Snare 1.wav"), b"not audio").unwrap();
        let mut before = DrumsUse::new();
        before.pads[15].settings.pan = 0.5;
        let kit = load(root, before.clone()).unwrap();
        assert_eq!(kit.pad_name(0), "Hit 2.WAV");
        assert_eq!(kit.pad_name(2), "Snare 2.wav");
        assert_eq!(kit.pad_name(6), "ClosedHiHat.wav");
        assert_eq!(kit.pad_name(10), "OH.wav");
        assert_eq!(kit.pads[10].settings.choke, kit.pads[6].settings.choke);
        assert_eq!(kit.pads[3], before.pads[3], "loops are not assigned");
        assert_eq!(kit.pads[15], before.pads[15]);
    }

    #[test]
    fn a_broken_folder_does_not_report_success_for_an_existing_sample_kit() {
        let dir = tempfile::tempdir().unwrap();
        let corrupt = dir.path().join("Snare.wav");
        std::fs::write(&corrupt, b"not audio").unwrap();
        let mut kit = DrumsUse::new();
        kit.pads[0].settings = PadKind::Sample.settings();
        kit.pads[0].sample = Some("old.wav".into());
        assert!(load(dir.path(), kit).unwrap_err().contains("Snare.wav"));
    }
}
