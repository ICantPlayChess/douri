//! Alias lookup for classic voicebanks, including Japanese transitions and English diphones.

use super::{read_optional_metadata, AriaNote, OtoEntry, Voicebank};
use prowave_project::aria::Phonemizer;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(serde::Deserialize)]
struct Dictionary {
    #[serde(default)]
    entries: Vec<Pronunciation>,
}

#[derive(serde::Deserialize)]
struct Pronunciation {
    grapheme: String,
    phonemes: Vec<String>,
}

pub(super) fn dictionary(root: &Path) -> Result<BTreeMap<String, Vec<String>>, String> {
    let path = root.join("arpasing.yaml");
    let Some(bytes) = read_optional_metadata(&path)? else {
        return Ok(BTreeMap::new());
    };
    let yaml = std::str::from_utf8(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let dictionary: Option<Dictionary> =
        serde_saphyr::from_str(yaml).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(dictionary
        .into_iter()
        .flat_map(|d| d.entries)
        .filter(|entry| !entry.phonemes.is_empty())
        .map(|entry| (entry.grapheme.to_lowercase(), entry.phonemes))
        .collect())
}

fn touching(a: &AriaNote, b: &AriaNote) -> bool {
    (a.start + a.duration - b.start).abs() <= 0.002
}

pub(super) fn resolve<'a>(
    bank: &'a Voicebank,
    line: &[AriaNote],
    i: usize,
) -> Result<Vec<(&'a OtoEntry, f64)>, String> {
    let note = &line[i];
    let prev = i
        .checked_sub(1)
        .and_then(|i| line.get(i))
        .filter(|p| touching(p, note));
    let next = line.get(i + 1).filter(|n| touching(note, n));
    let explicit = note.phoneme.trim();
    if !explicit.is_empty() {
        if let Some(oto) = bank
            .aliases
            .get(explicit)
            .or_else(|| bank.mapped_oto(explicit, note))
        {
            return Ok(vec![(oto, 1.0)]);
        }
        if matches!(note.phonemizer, Phonemizer::Auto | Phonemizer::EnArpasing)
            && is_arpa_hint(explicit)
        {
            return english(bank, line, i);
        }
        return Err(format!("unknown phoneme alias: {explicit}"));
    }
    if note.phonemizer != Phonemizer::EnArpasing {
        if let Some(oto) = japanese(bank, note, prev) {
            let use_vc = matches!(note.phonemizer, Phonemizer::JaCvvc | Phonemizer::Auto);
            if let Some((vc, len)) = next.filter(|_| use_vc).and_then(|next| {
                let vowel = vowel(&kana(note.lyric.trim()))?;
                let onset = onset(&kana(next.lyric.trim()))?;
                let vc = bank.mapped_oto(&format!("{vowel} {onset}"), note)?;
                let next_oto = japanese(bank, next, Some(note))?;
                let seconds = (next_oto.preutterance * 0.001).max(0.02);
                Some((vc, (seconds / note.duration).min(0.4)))
            }) {
                return Ok(vec![(oto, 1.0 - len), (vc, len)]);
            }
            return Ok(vec![(oto, 1.0)]);
        }
    }
    if matches!(note.phonemizer, Phonemizer::Auto | Phonemizer::EnArpasing) {
        return english(bank, line, i);
    }
    Err(format!("unknown phoneme alias: {}", note.lyric.trim()))
}

fn japanese<'a>(
    bank: &'a Voicebank,
    note: &AriaNote,
    previous: Option<&AriaNote>,
) -> Option<&'a OtoEntry> {
    let raw = note.lyric.trim();
    let syllable = if raw.is_empty() { "a" } else { raw };
    let previous = previous.and_then(|prev| vowel(&kana(prev.lyric.trim())));
    let previous_alias = previous.map_or("-", vowel_name);
    if matches!(syllable, "+" | "-") {
        return previous.and_then(|p| {
            bank.mapped_oto(&format!("{p} {}", kana(previous_alias)), note)
                .or_else(|| bank.mapped_oto(previous_alias, note))
                .or_else(|| bank.mapped_oto(&kana(previous_alias), note))
        });
    }
    let kana = kana(syllable);
    let vcv = note.phonemizer != Phonemizer::EnArpasing
        && (note.phonemizer != Phonemizer::JaCvvc || onset(&kana).is_none());
    vcv.then(|| {
        bank.mapped_oto_aliases(
            &[
                &format!("{previous_alias} {kana}"),
                &format!("{previous_alias} {syllable}"),
            ],
            note,
        )
    })
    .flatten()
    .or_else(|| bank.mapped_oto_aliases(&[syllable, &kana], note))
}

const VOWELS: [&str; 21] = [
    "aa", "ae", "ah", "ao", "aw", "ax", "ay", "eh", "er", "ey", "ih", "iy", "ix", "ow", "oy", "uh",
    "uw", "ux", "el", "em", "en",
];
const ARPA_CONSONANTS: [&str; 26] = [
    "b", "ch", "d", "dh", "dx", "f", "g", "hh", "jh", "k", "l", "m", "n", "ng", "nx", "p", "q",
    "r", "s", "sh", "t", "th", "v", "w", "y", "z",
];

fn arpa_hint(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|p| {
            p.trim_end_matches(|c: char| c.is_ascii_digit())
                .to_ascii_lowercase()
        })
        .collect()
}

fn is_arpa_hint(text: &str) -> bool {
    let symbols = arpa_hint(text);
    !symbols.is_empty()
        && symbols.iter().all(|s| {
            VOWELS.contains(&s.as_str()) || ARPA_CONSONANTS.contains(&s.as_str()) || s == "zh"
        })
}

fn arpa_words(bank: &Voicebank, lyric: &str, explicit: &str) -> Vec<String> {
    if !explicit.is_empty() && is_arpa_hint(explicit) {
        return arpa_hint(explicit);
    }
    let lyric = lyric.trim();
    if let Some((_, hint)) = lyric.strip_suffix(']').and_then(|s| s.rsplit_once('[')) {
        if is_arpa_hint(hint) {
            return arpa_hint(hint);
        }
    }
    if let Some(symbols) = bank.arpasing.get(&lyric.to_lowercase()) {
        return symbols.clone();
    }
    if lyric.is_empty() || lyric.chars().any(|c| !c.is_ascii_alphabetic() && c != '\'') {
        return Vec::new();
    }
    let lyric = lyric.to_ascii_lowercase();
    let common = match lyric.as_str() {
        "a" => "ah",
        "i" => "ay",
        "you" => "y uw",
        "we" => "w iy",
        "the" => "dh ah",
        "to" | "too" => "t uw",
        "of" => "ah v",
        "one" => "w ah n",
        "are" => "aa r",
        "is" => "ih z",
        "my" => "m ay",
        "your" => "y ao r",
        "our" => "aw er",
        "love" => "l ah v",
        "hello" => "hh eh l ow",
        "world" => "w er l d",
        "sing" => "s ih ng",
        "song" => "s ao ng",
        "sweet" => "s w iy t",
        "light" => "l ay t",
        "night" => "n ay t",
        "with" => "w ih dh",
        "through" => "th r uw",
        _ => return english_letters(&lyric),
    };
    arpa_hint(common)
}

fn english_letters(mut rest: &str) -> Vec<String> {
    const CLUSTERS: &[(&str, &str)] = &[
        ("tch", "ch"),
        ("igh", "ay"),
        ("sh", "sh"),
        ("ch", "ch"),
        ("th", "th"),
        ("ng", "ng"),
        ("ph", "f"),
        ("ck", "k"),
        ("ee", "iy"),
        ("ea", "iy"),
        ("oo", "uw"),
        ("ou", "aw"),
        ("ai", "ey"),
        ("ay", "ey"),
        ("oi", "oy"),
        ("ow", "ow"),
        ("er", "er"),
        ("ar", "aa r"),
        ("or", "ao r"),
        ("qu", "k w"),
    ];
    let mut result = Vec::new();
    while let Some(&first) = rest.as_bytes().first() {
        if let Some((tail, symbol)) = CLUSTERS
            .iter()
            .find_map(|&(prefix, symbol)| rest.strip_prefix(prefix).map(|tail| (tail, symbol)))
        {
            result.extend(arpa_hint(symbol));
            rest = tail;
            continue;
        }
        rest = &rest[1..];
        let silent_e = rest.len() == 2 && rest.ends_with('e');
        let symbol = match first {
            b'a' => {
                if silent_e {
                    "ey"
                } else {
                    "ae"
                }
            }
            b'e' => {
                if rest.is_empty() && !result.is_empty() {
                    ""
                } else {
                    "eh"
                }
            }
            b'i' => {
                if silent_e {
                    "ay"
                } else {
                    "ih"
                }
            }
            b'o' => {
                if silent_e {
                    "ow"
                } else {
                    "aa"
                }
            }
            b'u' => {
                if silent_e {
                    "uw"
                } else {
                    "ah"
                }
            }
            b'c' => {
                if rest.starts_with(['e', 'i', 'y']) {
                    "s"
                } else {
                    "k"
                }
            }
            b'g' if rest.starts_with(['e', 'i', 'y']) => "jh",
            b'h' => "hh",
            b'j' => "jh",
            b'q' => "k",
            b'x' => "k s",
            b'y' if rest.is_empty() => "iy",
            b'\'' => "",
            other => {
                result.push(char::from(other).to_string());
                continue;
            }
        };
        result.extend(arpa_hint(symbol));
    }
    result
}

fn extension(note: &AriaNote) -> bool {
    let lyric = note.lyric.trim();
    lyric == "-" || lyric == "..." || lyric.starts_with('+')
}

fn arpa_syllable(bank: &Voicebank, line: &[AriaNote], i: usize) -> Vec<String> {
    let mut head = i;
    while head > 0 && extension(&line[head]) && touching(&line[head - 1], &line[head]) {
        head -= 1;
    }
    if extension(&line[head]) {
        return Vec::new();
    }
    let carrier = &line[head];
    let word = arpa_words(bank, &carrier.lyric, &carrier.phoneme);
    let mut end = head + 1;
    while line
        .get(end)
        .is_some_and(|n| extension(n) && touching(&line[end - 1], n))
    {
        end += 1;
    }
    if end == head + 1 {
        return word;
    }
    let vowels: Vec<_> = word
        .iter()
        .enumerate()
        .filter_map(|(i, phone)| VOWELS.contains(&phone.as_str()).then_some(i))
        .collect();
    let relative = i - head;
    let prev = relative
        .checked_sub(1)
        .and_then(|i| vowels.get(i))
        .map(|i| i + 1);
    let from = if relative == 0 {
        0
    } else if let Some(prev) = prev {
        prev
    } else {
        return vowels
            .last()
            .map(|&v| vec![word[v].clone()])
            .unwrap_or_default();
    };
    let to = if i + 1 == end {
        word.len()
    } else {
        vowels.get(relative).map_or(word.len(), |v| v + 1)
    };
    if from >= to {
        vowels
            .last()
            .map(|&v| vec![word[v].clone()])
            .unwrap_or_default()
    } else {
        word[from..to].to_vec()
    }
}

fn english<'a>(
    bank: &'a Voicebank,
    line: &[AriaNote],
    i: usize,
) -> Result<Vec<(&'a OtoEntry, f64)>, String> {
    let note = &line[i];
    let raw = note.lyric.trim();
    let error = || {
        format!(
            "unknown phoneme alias: {raw} (check the Arpasing aliases or supply a phonetic hint)"
        )
    };
    let symbols = arpa_syllable(bank, line, i);
    let prior = i
        .checked_sub(1)
        .filter(|&p| touching(&line[p], note))
        .and_then(|p| arpa_syllable(bank, line, p).pop());
    let mut previous = prior.as_deref().unwrap_or("-");
    let following = line.get(i + 1).filter(|n| touching(note, n));
    let mut weighted = Vec::new();
    for current in &symbols {
        let oto = bank
            .mapped_oto(&format!("{previous} {current}"), note)
            .or_else(|| bank.mapped_oto(current, note))
            .or_else(|| bank.mapped_oto(&format!("- {current}"), note));
        let Some(oto) = oto else {
            if let Some(oto) = bank.mapped_oto(raw, note) {
                return Ok(vec![(oto, 1.0)]);
            }
            return Err(error());
        };
        let weight = if VOWELS.contains(&current.as_str()) {
            5.0
        } else {
            1.0
        };
        weighted.push((oto, weight));
        previous = current;
    }
    if weighted.is_empty() {
        return bank
            .mapped_oto(raw, note)
            .map(|oto| vec![(oto, 1.0)])
            .ok_or_else(error);
    }
    if following.is_none() {
        if let Some(release) = bank.mapped_oto(&format!("{previous} -"), note) {
            weighted.push((release, 1.0));
        }
    }
    let total: f64 = weighted.iter().map(|p| p.1).sum();
    for part in &mut weighted {
        part.1 /= total;
    }
    Ok(weighted)
}

const KANA_ROWS: [(&str, &str); 18] = [
    ("", "あいうえお"),
    ("k", "かきくけこ"),
    ("g", "がぎぐげご"),
    ("s", "さしすせそ"),
    ("z", "ざじずぜぞ"),
    ("t", "たちつてと"),
    ("d", "だぢづでど"),
    ("n", "なにぬねの"),
    ("h", "はひふへほ"),
    ("b", "ばびぶべぼ"),
    ("p", "ぱぴぷぺぽ"),
    ("m", "まみむめも"),
    ("r", "らりるれろ"),
    ("y", "や　ゆ　よ"),
    ("w", "わゐ　ゑを"),
    ("v", "　　ゔ　　"),
    ("x", "ぁぃぅぇぉ"),
    ("xy", "ゃ　ゅ　ょ"),
];

const VOWEL_NAMES: [char; 5] = ['a', 'i', 'u', 'e', 'o'];

fn vowel_name(c: char) -> &'static str {
    match c {
        'a' => "a",
        'i' => "i",
        'u' => "u",
        'e' => "e",
        'o' => "o",
        _ => "n",
    }
}

fn kana(text: &str) -> String {
    if text.is_ascii() {
        let roman = text.to_ascii_lowercase();
        if roman == "n" || roman == "nn" {
            return "ん".into();
        }
        let mut chars = roman.chars();
        if let Some(last) = chars.next_back() {
            if let Some(v) = VOWEL_NAMES.iter().position(|&c| c == last) {
                let onset = match chars.as_str() {
                    "sh" => "s",
                    "ch" | "ts" => "t",
                    "j" => "z",
                    "f" => "h",
                    other => other,
                };
                if let Some(row) = KANA_ROWS.iter().find(|(key, _)| *key == onset) {
                    if let Some(c) = row.1.chars().nth(v).filter(|c| !c.is_whitespace()) {
                        return c.to_string();
                    }
                }
                let palatal = match chars.as_str() {
                    "sh" => Some("s"),
                    "ch" => Some("t"),
                    "j" => Some("z"),
                    o => o.strip_suffix('y'),
                };
                if let Some(row) = palatal.and_then(|o| KANA_ROWS.iter().find(|(key, _)| *key == o))
                {
                    if let (Some(c), Some(y)) = (row.1.chars().nth(1), "ゃ　ゅ　ょ".chars().nth(v))
                    {
                        if !c.is_whitespace() && !y.is_whitespace() {
                            return [c, y].into_iter().collect();
                        }
                    }
                }
            }
        }
    }
    text.chars()
        .map(|c| {
            if ('ァ'..='ヶ').contains(&c) {
                char::from_u32(u32::from(c) - 96).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

fn vowel(kana: &str) -> Option<char> {
    let last = kana.chars().rev().find(|&c| c != 'ー')?;
    if last == 'ん' {
        return Some('n');
    }
    KANA_ROWS.iter().find_map(|(_, row)| {
        row.chars()
            .position(|c| c == last && !c.is_whitespace())
            .map(|i| VOWEL_NAMES[i])
    })
}

fn onset(kana: &str) -> Option<&'static str> {
    let mut chars = kana.chars();
    let first = chars.next()?;
    let special = match first {
        'し' => Some("sh"),
        'ち' => Some("ch"),
        'じ' | 'ぢ' => Some("j"),
        'つ' => Some("ts"),
        'ふ' => Some("f"),
        _ => None,
    };
    if special.is_some() {
        return special;
    }
    let (row, _) = KANA_ROWS.iter().find(|(_, chars)| chars.contains(first))?;
    if chars.next().is_some_and(|c| "ゃゅょ".contains(c)) {
        match *row {
            "k" => return Some("ky"),
            "g" => return Some("gy"),
            "n" => return Some("ny"),
            "h" => return Some("hy"),
            "b" => return Some("by"),
            "p" => return Some("py"),
            "m" => return Some("my"),
            "r" => return Some("ry"),
            _ => {}
        }
    }
    (!row.is_empty() && !row.starts_with('x')).then_some(*row)
}
