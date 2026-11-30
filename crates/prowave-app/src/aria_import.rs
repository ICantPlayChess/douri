//! Converts sequence files to an editable Aria region, without importing executable settings.

use crate::aria_voice::{decode_text, read_metadata};
use prowave_engine::{TempoCurve, TempoEvent, TempoMap};
use prowave_project::aria::{NoteData, Parameter, Phonemizer, Point, Shape, Tempo, Vibrato};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

const PPQ: f64 = 480.0;
const MAX_NOTES: usize = 16_384;

#[derive(Debug)]
pub struct Sequence {
    pub notes: Vec<SequenceNote>,
    pub tempos: Vec<Tempo>,
    pub length: f64,
    pub phonemizer: Option<Phonemizer>,
}

#[derive(Debug)]
pub struct SequenceNote {
    pub start: f64,
    pub end: f64,
    pub pitch: u8,
    pub velocity: u8,
    pub lyric: String,
    pub alias: String,
    pub data: NoteData,
}

impl Sequence {
    fn new() -> Self {
        Self {
            notes: Vec::new(),
            tempos: Vec::new(),
            length: 0.0,
            phonemizer: None,
        }
    }

    pub fn map(&self) -> TempoMap {
        TempoMap::new(
            self.tempos
                .iter()
                .map(|t| TempoEvent {
                    beat: t.beat,
                    bpm: t.bpm as f32,
                    curve: TempoCurve::Step,
                })
                .collect(),
            Vec::new(),
        )
    }

    fn tempo(&mut self, beat: f64, bpm: f64) -> Result<(), String> {
        if !(1.0..=1000.0).contains(&bpm) || !beat.is_finite() || beat < 0.0 {
            return Err(format!("invalid sequence tempo {bpm} at beat {beat}"));
        }
        self.tempos.push(Tempo { beat, bpm });
        Ok(())
    }

    fn finish(&mut self, initial: f64) -> Result<(), String> {
        if self.notes.is_empty() {
            return Err("the sequence contains no sung notes".into());
        }
        if self.notes.len() > MAX_NOTES {
            return Err(format!("the sequence has more than {MAX_NOTES} notes"));
        }
        self.notes.sort_by(|a, b| a.start.total_cmp(&b.start));
        self.tempos.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        self.tempos.dedup_by(|a, b| {
            if a.beat == b.beat {
                *b = *a;
                true
            } else {
                false
            }
        });
        if !self.tempos.first().is_some_and(|t| t.beat == 0.0) {
            if !(1.0..=1000.0).contains(&initial) {
                return Err(format!("invalid initial tempo {initial}"));
            }
            self.tempos.insert(
                0,
                Tempo {
                    beat: 0.0,
                    bpm: initial,
                },
            );
        }
        Ok(())
    }
}

pub fn is_sequence(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ust") || ext.eq_ignore_ascii_case("ustx"))
}

pub fn load(path: &Path) -> Result<Sequence, String> {
    let bytes = read_metadata(path)?;
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ustx"))
    {
        let text = decode_text(path, &bytes, Some(encoding_rs::UTF_8))?;
        ustx(&text)
    } else {
        let text = decode_text(path, &bytes, None)?;
        ust(&text)
    }
    .map_err(|e| format!("{}: {e}", path.display()))
}

fn lyric_and_alias(text: &str) -> (String, String) {
    let text = text.trim();
    if let Some((lyric, alias)) = text.strip_suffix(']').and_then(|s| s.rsplit_once('[')) {
        (lyric.trim().into(), alias.trim().into())
    } else {
        (text.into(), String::new())
    }
}

type Fields<'a> = BTreeMap<&'a str, &'a str>;

fn ust(text: &str) -> Result<Sequence, String> {
    let mut result = Sequence::new();
    let mut initial = 120.0;
    let mut cursor = 0.0;
    let mut starts_at = 0.0;
    let mut pending_pitch = Vec::new();
    for block in text.split("[#").skip(1) {
        let Some((section, body)) = block.split_once(']') else {
            return Err("unterminated UST section".into());
        };
        let fields: Fields<'_> = body
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| (key.trim(), value.trim()))
            .collect();
        if section == "SETTING" {
            if let Some(value) = fields.get("Tempo") {
                initial = value.parse().map_err(|_| "invalid UST setting Tempo")?;
            }
            continue;
        }
        if section.eq_ignore_ascii_case("TRACKEND") {
            break;
        }
        if section.parse::<u32>().is_err() {
            continue;
        }
        let ticks = |key: &str| -> Result<Option<u32>, String> {
            fields
                .get(key)
                .map(|v| {
                    v.parse()
                        .map_err(|_| format!("UST note {section}: invalid {key}"))
                })
                .transpose()
        };
        let n = ticks("Duration")?
            .or(ticks("Length")?)
            .filter(|&n| n > 0)
            .ok_or_else(|| format!("UST note {section}: missing note length"))?;
        starts_at = ticks("Delta")?.map_or(cursor, |d| starts_at + f64::from(d) / PPQ);
        let end = starts_at + f64::from(n) / PPQ;
        cursor = end;
        result.length = result.length.max(end);
        if let Some(value) = fields.get("Tempo") {
            let bpm = value
                .parse()
                .map_err(|_| format!("UST note {section}: invalid Tempo"))?;
            result.tempo(starts_at, bpm)?;
        }
        let text = fields.get("Lyric").copied().unwrap_or_default();
        if text.eq_ignore_ascii_case("R") {
            continue;
        }
        let pitch = ticks("NoteNum")?
            .filter(|&value| value <= 127)
            .ok_or_else(|| format!("UST note {section}: expected a MIDI note number"))?
            as u8;
        let (lyric, alias) = lyric_and_alias(text);
        let mut data = NoteData {
            consonant_velocity: number(&fields, "Velocity"),
            modulation: number(&fields, "Modulation"),
            ..NoteData::default()
        };
        data.expressions[0] = number(&fields, "Intensity");
        if let Some(flags) = fields.get("Flags") {
            data.expressions[1] = ust_flag(flags, 'B');
            data.expressions[2] = ust_flag(flags, 'g');
        }
        if let Some(vbr) = fields.get("VBR") {
            let mut values = numbers(vbr);
            let mut vibrato = Vibrato::default();
            for field in [
                &mut vibrato.length,
                &mut vibrato.period,
                &mut vibrato.depth,
                &mut vibrato.fade_in,
                &mut vibrato.fade_out,
                &mut vibrato.phase,
                &mut vibrato.drift,
            ] {
                if let Some(Some(n)) = values.next() {
                    *field = n;
                }
            }
            data.vibrato = vibrato;
        }
        pending_pitch.push(mode2(&fields));
        result.notes.push(SequenceNote {
            start: starts_at,
            end,
            pitch,
            velocity: 100,
            lyric,
            alias,
            data,
        });
    }
    result.finish(initial)?;
    let map = result.map();
    for (note, points) in result.notes.iter_mut().zip(pending_pitch) {
        add_pitch(note, &map, points);
    }
    Ok(result)
}

fn number(fields: &Fields<'_>, key: &str) -> Option<f32> {
    fields
        .get(key)?
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}

fn numbers(text: &str) -> impl Iterator<Item = Option<f32>> + '_ {
    text.split([',', ';'])
        .map(|s| s.trim().parse::<f32>().ok().filter(|v| v.is_finite()))
}

fn ust_flag(flags: &str, flag: char) -> Option<f32> {
    let (_, value) = flags.rsplit_once(flag)?;
    let end = value
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(value.len());
    value[..end].parse::<f32>().ok().filter(|f| f.is_finite())
}

#[derive(Deserialize)]
struct PitchPoint {
    x: f32,
    y: f32,
    #[serde(default)]
    shape: Shape,
}

fn mode2(fields: &Fields<'_>) -> Vec<PitchPoint> {
    let Some(pbs) = fields.get("PBS") else {
        return Vec::new();
    };
    let mut first = numbers(pbs);
    let mut x = first.next().flatten().unwrap_or_default();
    let mut points = vec![PitchPoint {
        x,
        y: first.next().flatten().unwrap_or_default(),
        shape: Shape::EaseInOut,
    }];
    let mut heights = fields.get("PBY").into_iter().flat_map(|s| numbers(s));
    let widths = fields.get("PBW").into_iter().flat_map(|s| numbers(s));
    let mut shapes = fields.get("PBM").into_iter().flat_map(|s| s.split(','));
    for width in widths {
        if let Some(previous) = points.last_mut() {
            previous.shape = match shapes.next().map(str::trim) {
                Some("s") => Shape::Linear,
                Some("r") => Shape::EaseIn,
                Some("j") => Shape::EaseOut,
                _ => Shape::EaseInOut,
            };
        }
        x += width.unwrap_or_default();
        points.push(PitchPoint {
            x,
            y: heights.next().flatten().unwrap_or_default(),
            shape: Shape::Linear,
        });
    }
    points
}

fn add_pitch(note: &mut SequenceNote, map: &TempoMap, points: Vec<PitchPoint>) {
    let seconds = (map.seconds_at(note.end) - map.seconds_at(note.start)) as f32;
    note.data.curves[Parameter::PitchBend as usize].extend(points.into_iter().map(|p| Point {
        at: p.x / (1000.0 * seconds),
        value: p.y * 10.0,
        shape: p.shape,
    }));
    note.data.normalize();
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Ustx {
    resolution: Option<u32>,
    bpm: Option<f64>,
    tempos: Vec<UstxTempo>,
    tracks: Vec<UstxTrack>,
    voice_parts: Vec<UstxPart>,
}

#[derive(Deserialize)]
struct UstxTempo {
    position: u32,
    bpm: f64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UstxTrack {
    phonemizer: String,
    voice_color_names: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UstxPart {
    position: u32,
    duration: u32,
    track_no: usize,
    notes: Vec<UstxNote>,
    curves: Vec<UstxCurve>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UstxNote {
    position: u32,
    duration: u32,
    tone: u8,
    lyric: String,
    tuning: f32,
    pitch: UstxPitch,
    vibrato: Vibrato,
    phoneme_expressions: Vec<UstxExpression>,
    phoneme_overrides: Vec<UstxOverride>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UstxPitch {
    data: Vec<PitchPoint>,
}

#[derive(Deserialize)]
struct UstxExpression {
    index: Option<usize>,
    abbr: String,
    value: f32,
}

#[derive(Deserialize)]
struct UstxOverride {
    index: Option<usize>,
    phoneme: Option<String>,
}

#[derive(Deserialize)]
struct UstxCurve {
    abbr: String,
    xs: Vec<u32>,
    ys: Vec<f32>,
}

fn source_parameter(abbr: &str) -> Option<Parameter> {
    match abbr.to_ascii_lowercase().as_str() {
        "exp" | "vol" | "dyn" => Some(Parameter::Expression),
        "air" | "bre" | "brec" => Some(Parameter::Air),
        "cha" | "gen" | "genc" => Some(Parameter::Character),
        "atk" => Some(Parameter::Attack),
        "pitd" => Some(Parameter::PitchBend),
        _ => None,
    }
}

fn source_value(abbr: &str, value: f32) -> f32 {
    if abbr.eq_ignore_ascii_case("dyn") {
        100.0 * 10_f32.powf(value / 200.0)
    } else {
        value
    }
}

fn ustx(text: &str) -> Result<Sequence, String> {
    let doc: Ustx = serde_saphyr::from_str(text).map_err(|e| e.to_string())?;
    let ppq = f64::from(doc.resolution.unwrap_or(PPQ as u32));
    if ppq <= 0.0 {
        return Err("USTX resolution must be positive".into());
    }
    let tracks = doc.voice_parts.iter().filter(|part| !part.notes.is_empty());
    let track_no = tracks
        .clone()
        .next()
        .ok_or("USTX contains no voice parts")?
        .track_no;
    if tracks.into_iter().any(|p| p.track_no != track_no) {
        return Err(
            "select a USTX with one vocal track when importing into a single region".into(),
        );
    }
    let mut seq = Sequence::new();
    for t in doc.tempos {
        seq.tempo(f64::from(t.position) / ppq, t.bpm)?;
    }
    if !seq.tempos.iter().any(|t| t.beat == 0.0) {
        seq.tempo(0.0, doc.bpm.unwrap_or(120.0))?;
    }
    let track = doc.tracks.get(track_no);
    if let Some(track) = track {
        let id = track.phonemizer.to_ascii_lowercase();
        seq.phonemizer = [
            ("japanesevcv", Phonemizer::JaVcv),
            ("japanesecvvc", Phonemizer::JaCvvc),
            ("arpasing", Phonemizer::EnArpasing),
        ]
        .into_iter()
        .find_map(|(key, mode)| id.contains(key).then_some(mode));
    }
    let map = seq.map();
    for part in doc.voice_parts {
        let origin = f64::from(part.position);
        seq.length = seq.length.max((origin + f64::from(part.duration)) / ppq);
        for source in part.notes {
            let start = (origin + f64::from(source.position)) / ppq;
            let end = start + f64::from(source.duration) / ppq;
            if source.duration == 0 || source.tone > 127 {
                return Err(format!("invalid USTX note at tick {}", source.position));
            }
            seq.length = seq.length.max(end);
            let (lyric, mut alias) = lyric_and_alias(&source.lyric);
            if let Some(override_alias) = source
                .phoneme_overrides
                .into_iter()
                .filter(|o| o.index.unwrap_or_default() == 0)
                .find_map(|o| o.phoneme.filter(|a| !a.is_empty()))
            {
                alias = override_alias;
            }
            let mut data = NoteData {
                vibrato: source.vibrato,
                tuning: source.tuning,
                ..NoteData::default()
            };
            for expression in source.phoneme_expressions {
                if expression.index.unwrap_or_default() != 0 || !expression.value.is_finite() {
                    continue;
                }
                let value = expression.value;
                match expression.abbr.as_str() {
                    "vel" => data.consonant_velocity = Some(value),
                    "mod" => data.modulation = Some(value),
                    "clr" => {
                        data.voice_color = track
                            .and_then(|t| t.voice_color_names.get(value.max(0.0) as usize))
                            .cloned();
                    }
                    abbr => {
                        if let Some(i) =
                            source_parameter(abbr).and_then(Parameter::expression_index)
                        {
                            data.expressions[i] = Some(source_value(abbr, value));
                        }
                    }
                }
            }
            let mut note = SequenceNote {
                start,
                end,
                pitch: source.tone,
                velocity: 100,
                lyric,
                alias,
                data,
            };
            add_pitch(&mut note, &map, source.pitch.data);
            for curve in &part.curves {
                apply_curve(&mut note, &map, origin, ppq, curve);
            }
            note.data.normalize();
            seq.notes.push(note);
        }
    }
    seq.finish(120.0)?;
    Ok(seq)
}

fn apply_curve(note: &mut SequenceNote, map: &TempoMap, origin: f64, ppq: f64, curve: &UstxCurve) {
    let Some(parameter) = source_parameter(&curve.abbr) else {
        return;
    };
    let from = map.seconds_at(note.start);
    let span = map.seconds_at(note.end) - from;
    let value = |y| source_value(&curve.abbr, y);
    let lo = (note.start * ppq - origin).round() as u32;
    let hi = (note.end * ppq - origin).round() as u32;
    let source = curve.xs.iter().copied().zip(curve.ys.iter().copied());
    let interpolate = |tick: u32| -> Option<f32> {
        let i = curve.xs.partition_point(|&x| x < tick);
        match (
            i.checked_sub(1)
                .and_then(|i| curve.xs.get(i).zip(curve.ys.get(i))),
            curve.xs.get(i).zip(curve.ys.get(i)),
        ) {
            (Some((&a, &x)), Some((&b, &y))) if a != b => {
                Some(value(x + (y - x) * ((tick - a) as f32 / (b - a) as f32)))
            }
            (Some((_, &v)), _) | (_, Some((_, &v))) => Some(value(v)),
            _ => None,
        }
    };
    let mut base = NoteData::default();
    let index = parameter as usize;
    if parameter == Parameter::PitchBend {
        base.curves[index] = std::mem::take(&mut note.data.curves[index]);
        note.data.curves[index].extend(base.curves[index].iter().map(|p| {
            let beat = map.beat_at(from + f64::from(p.at) * span);
            let delta = interpolate((beat * ppq - origin).round() as u32).unwrap_or(0.0);
            Point {
                value: p.value + delta,
                ..*p
            }
        }));
    }
    let update = |tick: u32, v: f32| Point {
        at: ((map.seconds_at((origin + f64::from(tick)) / ppq) - from) / span) as f32,
        value: v,
        shape: Shape::Linear,
    };
    let lo_idx = curve.xs.partition_point(|&x| x <= lo);
    let hi_idx = curve.xs.partition_point(|&x| x < hi);
    let samples = source
        .skip(lo_idx)
        .take(hi_idx.saturating_sub(lo_idx))
        .map(|(x, y)| (x, value(y)));
    for (tick, v) in interpolate(lo)
        .map(|v| (lo, v))
        .into_iter()
        .chain(samples)
        .chain(interpolate(hi).map(|v| (hi, v)))
    {
        let mut point = update(tick, v);
        if parameter == Parameter::PitchBend {
            point.value += base.value(parameter, point.at, 0.0);
        }
        note.data.curves[index].push(point);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ust_rest_quantities_tempo_and_pitch_are_preserved() {
        let sequence = ust("[#SETTING]\nTempo=120\n[#0000]\nLength=480\nLyric=R\n\
             [#0001]\nLength=480\nLyric=か\nNoteNum=62\nTempo=60\n\
             PBS=-20;0\nPBW=520\nPBY=10\nVBR=60,150,25,10,10,0,0\n[#TRACKEND]\n")
        .unwrap();
        assert_eq!(sequence.notes[0].start, 1.0);
        assert!((sequence.map().seconds_at(sequence.length) - 1.5).abs() < 0.001);
        assert_eq!(sequence.notes[0].data.vibrato.length, 60.0);
        let pitch = sequence.notes[0].data.points(Parameter::PitchBend);
        assert!(pitch[0].at < 0.0);
        assert_eq!(pitch[1].value, 100.0);
    }

    #[test]
    fn ustx_keeps_part_offsets_colors_and_explicit_aliases() {
        let sequence = ustx(
            r"resolution: 480
tempos: [{position: 0, bpm: 90}]
tracks: [{phonemizer: JapaneseVCVPhonemizer, voice_color_names: [Soft]}]
voice_parts:
- position: 480
  duration: 960
  notes:
  - position: 240
    duration: 480
    tone: 65
    lyric: ka
    phoneme_overrides: [{index: 0, phoneme: 'a か'}]
    phoneme_expressions: [{index: 0, abbr: clr, value: 0}]
",
        )
        .unwrap();
        assert_eq!(sequence.notes[0].start, 1.5);
        assert_eq!(sequence.length, 3.0);
        assert_eq!(sequence.phonemizer, Some(Phonemizer::JaVcv));
        assert_eq!(sequence.notes[0].alias, "a か");
        assert_eq!(sequence.notes[0].data.voice_color.as_deref(), Some("Soft"));
    }
}
