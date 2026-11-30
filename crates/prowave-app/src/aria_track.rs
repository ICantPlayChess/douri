//! Aria voicebank setup, sequence import, and background phrase rendering.
//!
//! The editor gives the worker an [`AriaRenderJob`] snapshot and caches the finished WAV.
//! The separation follows OpenUtau (MIT License; Copyright (c) 2014 StAkira / OpenUtau
//! contributors). The audio callback only plays the finished file.
use crate::aria_voice::{self, AriaNote, AriaPart, AriaRenderJob, Resampler, Voicebank};
use crate::i18n::{tr, trf};
use crate::model::{Note, Project, Region, TrackKind};
use crate::{theme, UiState};
use prowave_engine::AudioFile;
use prowave_project::aria::NoteData;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(400);
const MAX_RENDERS: usize = 2;

struct Render {
    key: u64,
    result: Receiver<Result<AudioFile, String>>,
}

type BankResult = Result<Arc<Voicebank>, String>;
type BankLoad = Result<(Arc<Voicebank>, Option<egui::ColorImage>), String>;

#[derive(Default)]
pub struct AriaState {
    pub open: bool,
    window: Option<(egui::LayerId, egui::Rect)>,
    default_bank: Option<PathBuf>,
    banks: BTreeMap<PathBuf, BankResult>,
    loaded: BTreeSet<PathBuf>,
    portraits: HashMap<PathBuf, egui::TextureHandle>,
    scanning: Option<(PathBuf, Receiver<BankLoad>)>,
    // Only the local file picker sets the executable; project data never does.
    resampler: Resampler,
    cache_dir: Option<PathBuf>,
    renders: Vec<Render>,
    seen: HashMap<(usize, usize), (u64, Instant)>,
    errors: HashMap<u64, String>,
}

pub fn ordered_notes(r: &Region) -> Vec<usize> {
    let mut notes: Vec<_> = r
        .notes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| (n.start.is_finite() && n.len.is_finite() && n.len > 0.0).then_some(i))
        .collect();
    notes.sort_by(|&a, &b| {
        let (a, b) = (&r.notes[a], &r.notes[b]);
        a.start.total_cmp(&b.start).then(b.pitch.cmp(&a.pitch))
    });
    notes.dedup_by(|b, a| (r.notes[*a].start - r.notes[*b].start).abs() < 1e-4);
    notes
}

pub fn line_of(p: &Project, ti: usize, r: &Region, part: &AriaPart) -> Vec<AriaNote> {
    let map = p.tempo_map();
    let origin = p.region_start_beats(r);
    let at = |beat: f64| map.seconds_at(origin + beat) - map.seconds_at(origin);
    let region_end = p.region_len_beats(r);
    let shift = i32::from(r.params.transpose) + i32::from(p.tracks[ti].params.transpose);
    let notes = ordered_notes(r);
    let mut words = part.legacy_lyrics.split_whitespace();
    notes
        .iter()
        .enumerate()
        .filter_map(|(i, &idx)| {
            let n = &r.notes[idx];
            let word = words.next().unwrap_or_default();
            let start = f64::from(n.start).max(0.0);
            let end = f64::from(n.start + n.len).min(region_end).min(
                notes
                    .get(i + 1)
                    .map_or(region_end, |&next| f64::from(r.notes[next].start)),
            );
            let duration = at(end) - at(start);
            let data = n.aria_id.and_then(|id| part.note_data.get(&id)).cloned();
            (!n.mute && duration.is_finite() && duration > 0.0).then(|| AriaNote {
                start: at(start),
                duration,
                pitch: (i32::from(n.pitch) + shift).clamp(0, 127) as u8,
                velocity: n.vel,
                lyric: if n.lyric.is_empty() {
                    word
                } else {
                    n.lyric.as_str()
                }
                .into(),
                phoneme: n.phoneme.as_str().into(),
                voice_color: data
                    .as_ref()
                    .and_then(|d| d.voice_color.clone())
                    .or_else(|| {
                        (!part.settings.voice_color.is_empty())
                            .then(|| part.settings.voice_color.clone())
                    }),
                data,
                expression_defaults: part.settings.expressions,
                phonemizer: part.settings.phonemizer,
                tempo: map.tempo_at(origin + start),
            })
        })
        .collect()
}

fn poll_banks(ctx: &egui::Context, p: &Project, state: &mut AriaState) {
    let paths: BTreeSet<_> = p
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Aria)
        .flat_map(|t| &t.regions)
        .filter_map(|r| r.aria.as_ref()?.voicebank.clone())
        .chain(state.default_bank.clone())
        .chain(state.loaded.iter().cloned())
        .collect();
    if let Some((path, rx)) = state.scanning.take() {
        match rx.try_recv() {
            Ok(Ok((bank, portrait))) => {
                if let Some(image) = portrait {
                    let texture = ctx.load_texture(
                        format!("aria portrait {}", path.display()),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    state.portraits.insert(path.clone(), texture);
                }
                state.banks.insert(path, Ok(bank));
            }
            Ok(Err(e)) => {
                state.banks.insert(path, Err(e));
            }
            Err(TryRecvError::Disconnected) => {
                state
                    .banks
                    .insert(path, Err("voicebank worker stopped".into()));
            }
            Err(TryRecvError::Empty) => state.scanning = Some((path, rx)),
        }
    }
    state.banks.retain(|path, _| paths.contains(path));
    state.portraits.retain(|path, _| paths.contains(path));
    if state.scanning.is_none() {
        if let Some(path) = paths
            .into_iter()
            .find(|path| !state.banks.contains_key(path))
        {
            let (tx, rx) = mpsc::channel();
            let job = path.clone();
            let repaint = ctx.clone();
            match std::thread::Builder::new()
                .name("douri-voicebank".into())
                .spawn(move || {
                    let result = Voicebank::load(&job).map(|bank| {
                        let portrait = bank.image.as_deref().and_then(|path| {
                            match load_portrait(&job, path) {
                                Ok(image) => Some(image),
                                Err(e) => {
                                    tracing::warn!("Aria portrait {}: {e}", path.display());
                                    None
                                }
                            }
                        });
                        (Arc::new(bank), portrait)
                    });
                    let _ = tx.send(result);
                    repaint.request_repaint();
                }) {
                Ok(_) => state.scanning = Some((path, rx)),
                Err(e) => {
                    state.banks.insert(path, Err(e.to_string()));
                }
            }
        }
    }
}

fn load_portrait(root: &Path, path: &Path) -> Result<egui::ColorImage, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if !path.starts_with(root) || !path.is_file() {
        return Err("expected a portrait inside the voicebank".into());
    }
    let mut reader = image::ImageReader::open(path)
        .and_then(image::ImageReader::with_guessed_format)
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(80 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|e| e.to_string())?
        .thumbnail(160, 160)
        .into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    ))
}

fn cache_dir() -> PathBuf {
    crate::recent_files::config_dir()
        .map(|dir| dir.join("aria-cache"))
        .unwrap_or_else(|| std::env::temp_dir().join(format!("douri-aria-{}", std::process::id())))
}

fn render_file(dir: &Path, job: &AriaRenderJob, key: u64) -> Result<AudioFile, String> {
    static CLEANED: Once = Once::new();
    CLEANED.call_once(|| crate::flex_edit::clean_cache(dir, 14));
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{key:016x}.wav"));
    if path.is_file() {
        match AudioFile::open(&path) {
            Ok(file) => return Ok(file),
            Err(e) => tracing::warn!("rebuilding Aria cache {}: {e}", path.display()),
        }
    }
    let stereo = job.render()?;
    let temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    prowave_engine::write_wav(temp.path(), &stereo, aria_voice::RATE).map_err(|e| e.to_string())?;
    temp.persist(&path).map_err(|e| e.to_string())?;
    AudioFile::open(&path).map_err(|e| e.to_string())
}

fn clear_sound(region: &mut Region) -> bool {
    if let Some(part) = &mut region.aria {
        part.rendered = None;
    }
    region.audio.take().is_some()
}

pub fn poll(ctx: &egui::Context, p: &mut Project, s: &mut UiState) {
    let state = &mut s.aria;
    for track in p.tracks.iter_mut().filter(|t| t.kind == TrackKind::Aria) {
        for region in &mut track.regions {
            if region.aria.is_none() && region.audio.is_none() {
                region.aria = Some(AriaPart {
                    voicebank: state.default_bank.clone(),
                    ..AriaPart::default()
                });
            }
        }
    }
    poll_banks(ctx, p, state);
    let mut done = HashMap::new();
    state.renders.retain(|job| {
        match job.result.try_recv() {
            Ok(result) => {
                done.insert(job.key, result);
            }
            Err(TryRecvError::Disconnected) => {
                done.insert(job.key, Err("render worker stopped".into()));
            }
            Err(TryRecvError::Empty) => return true,
        }
        false
    });
    let mut previous = std::mem::take(&mut state.seen);
    let mut live_keys = HashSet::new();
    for ti in 0..p.tracks.len() {
        if p.tracks[ti].kind != TrackKind::Aria {
            continue;
        }
        for ri in 0..p.tracks[ti].regions.len() {
            let region = &p.tracks[ti].regions[ri];
            let Some(part) = &region.aria else { continue };
            let line = line_of(p, ti, region, part);
            let bank = part
                .voicebank
                .as_ref()
                .and_then(|path| state.banks.get(path));
            if line.is_empty() || part.voicebank.is_none() || bank.is_some_and(Result::is_err) {
                p.song_rev += u64::from(clear_sound(&mut p.tracks[ti].regions[ri]));
                continue;
            }
            let Some(Ok(bank)) = bank else {
                continue;
            };
            let job = AriaRenderJob::new(Arc::clone(bank), state.resampler.clone(), line);
            let key = job.cache_key();
            live_keys.insert(key);
            let since = previous
                .remove(&(ti, ri))
                .filter(|(old, _)| *old == key)
                .map_or_else(Instant::now, |(_, since)| since);
            state.seen.insert((ti, ri), (key, since));
            if part.rendered == Some(key) && region.audio.is_some() {
                continue;
            }
            if let Some(result) = done.get(&key) {
                match result {
                    Ok(file) => {
                        let region = &mut p.tracks[ti].regions[ri];
                        region.audio = Some(crate::import::audio_region(file.clone(), ctx));
                        if let Some(part) = &mut region.aria {
                            part.rendered = Some(key);
                        }
                        p.song_rev += 1;
                    }
                    Err(e) if !state.errors.contains_key(&key) => {
                        s.status = Some(trf("Aria: cannot make the sound: {}", &[e]));
                        state.errors.insert(key, e.clone());
                        p.song_rev += u64::from(clear_sound(&mut p.tracks[ti].regions[ri]));
                    }
                    Err(_) => {
                        p.song_rev += u64::from(clear_sound(&mut p.tracks[ti].regions[ri]));
                    }
                }
                continue;
            }
            if state.errors.contains_key(&key) {
                p.song_rev += u64::from(clear_sound(&mut p.tracks[ti].regions[ri]));
                continue;
            }
            if state.renders.iter().any(|j| j.key == key) {
                continue;
            }
            if since.elapsed() < SETTLE {
                ctx.request_repaint_after(SETTLE.saturating_sub(since.elapsed()));
                continue;
            }
            if state.renders.len() >= MAX_RENDERS {
                continue;
            }
            let (tx, result) = mpsc::channel();
            let repaint = ctx.clone();
            let dir = state.cache_dir.get_or_insert_with(cache_dir).clone();
            match std::thread::Builder::new()
                .name("douri-aria".into())
                .spawn(move || {
                    let _ = tx.send(render_file(&dir, &job, key));
                    repaint.request_repaint();
                }) {
                Ok(_) => state.renders.push(Render { key, result }),
                Err(e) => {
                    s.status = Some(trf("Aria: cannot make the sound: {}", &[&e]));
                    state.errors.insert(key, e.to_string());
                    p.song_rev += u64::from(clear_sound(&mut p.tracks[ti].regions[ri]));
                }
            }
        }
    }
    state.errors.retain(|key, _| live_keys.contains(key));
    if state.scanning.is_some() || !state.renders.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

pub fn selected(p: &Project, s: &UiState) -> Option<(usize, usize)> {
    let ti = p.selected_track;
    let track = p.tracks.get(ti).filter(|t| t.kind == TrackKind::Aria)?;
    s.tracks
        .selected
        .filter(|&(t, r)| t == ti && track.regions.get(r).is_some_and(|r| !r.is_audio()))
        .or_else(|| {
            let regions = track
                .regions
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.is_audio());
            regions
                .clone()
                .find(|(_, r)| {
                    p.region_start_beats(r) <= p.position_beats
                        && p.region_end_beats(r) > p.position_beats
                })
                .or_else(|| regions.into_iter().next())
                .map(|(ri, _)| (ti, ri))
        })
}

fn setup_target(p: &Project, s: &UiState) -> Option<(usize, usize)> {
    if s.bottom == crate::Bottom::Aria {
        s.aria_dock.target(p).or_else(|| selected(p, s))
    } else {
        selected(p, s)
    }
}

pub fn create_region(p: &mut Project, s: &mut UiState) {
    let bar = p.beats_to_bar(p.position_beats).floor() as f32 + 1.0;
    let ti = p.selected_track;
    if let Some(track) = p
        .tracks
        .get_mut(ti)
        .filter(|track| track.kind == TrackKind::Aria)
    {
        let mut region = Region::new_midi(tr("Aria"), bar, 1.0);
        region.aria = Some(AriaPart {
            voicebank: s.aria.default_bank.clone(),
            ..AriaPart::default()
        });
        let ri = track.regions.len();
        track.regions.push(region);
        s.tracks.select_only(ti, ri);
        p.song_rev += 1;
    }
}

fn choose_bank(path: PathBuf, p: &mut Project, s: &mut UiState) {
    s.aria.banks.remove(&path);
    s.aria.portraits.remove(&path);
    s.aria.errors.clear();
    s.aria.loaded.insert(path.clone());
    s.aria.default_bank = Some(path.clone());
    if let Some(target) = setup_target(p, s) {
        set_bank(p, target, Some(path));
    }
}

pub fn set_bank(p: &mut Project, (ti, ri): (usize, usize), path: Option<PathBuf>) {
    let r = &mut p.tracks[ti].regions[ri];
    let part = r.aria.get_or_insert_with(AriaPart::default);
    if part.voicebank != path {
        part.voicebank = path;
        part.settings.voice_color.clear();
        part.rendered = None;
        r.audio = None;
        p.song_rev += 1;
    }
}

impl AriaState {
    pub fn bank(&self, path: Option<&Path>) -> Option<&Voicebank> {
        self.banks.get(path?)?.as_ref().ok().map(Arc::as_ref)
    }

    pub fn banks(&self) -> impl Iterator<Item = (&Path, &Voicebank)> {
        self.banks
            .iter()
            .filter_map(|(p, b)| Some((p.as_path(), b.as_ref().ok()?.as_ref())))
    }

    pub fn render_status(
        &self,
        (ti, ri): (usize, usize),
        part: &AriaPart,
    ) -> (&'static str, Option<&str>) {
        if let Some(Err(error)) = part.voicebank.as_ref().and_then(|p| self.banks.get(p)) {
            return (tr("Unavailable"), Some(error));
        }
        if let Some((key, _)) = self.seen.get(&(ti, ri)) {
            if let Some(error) = self.errors.get(key) {
                return (tr("Unavailable"), Some(error));
            }
            if part.rendered == Some(*key) {
                return (tr("Ready"), None);
            }
            return (tr("Singing…"), None);
        }
        (tr("Waiting…"), None)
    }
}

pub fn edit_data(r: &mut Region, index: usize) -> Option<&mut NoteData> {
    let id = r.notes.get(index)?.aria_id;
    let part = r.aria.as_mut()?;
    let data = id.and_then(|id| part.note_data.get(&id));
    let shared = id.is_some()
        && r.notes
            .iter()
            .enumerate()
            .any(|(i, n)| i != index && n.aria_id == id);
    let new_id = if data.is_some() && !shared {
        id?
    } else {
        part.insert_data(data.cloned().unwrap_or_default())
    };
    r.notes[index].aria_id = Some(new_id);
    part.note_data.get_mut(&new_id).map(Arc::make_mut)
}

fn import_sequence(path: &Path, p: &mut Project, s: &mut UiState) {
    let Some((ti, ri)) = setup_target(p, s) else {
        s.status = Some(tr("Select an Aria region to edit its notes.").into());
        return;
    };
    let seq = match crate::aria_import::load(path) {
        Ok(seq) => seq,
        Err(e) => {
            s.status = Some(trf("Aria: cannot import sequence: {}", &[&e]));
            return;
        }
    };
    let origin = p.region_start_beats(&p.tracks[ti].regions[ri]);
    let project = p.tempo_map();
    let source = seq.map();
    let from = project.seconds_at(origin);
    // Preserve the imported performance's timing without changing the tempo of other tracks.
    let local_at = |beat| project.beat_at(from + source.seconds_at(beat)) - origin;
    let len_bars = (p.beats_to_bar(origin + local_at(seq.length)) - p.beats_to_bar(origin))
        .max(1.0 / 64.0) as f32;
    let region = &mut p.tracks[ti].regions[ri];
    let part = region.aria.get_or_insert_with(AriaPart::default);
    part.rendered = None;
    part.legacy_lyrics.clear();
    part.note_data.clear();
    part.source_tempos = seq.tempos;
    if let Some(mode) = seq.phonemizer {
        part.settings.phonemizer = mode;
    }
    region.notes = seq
        .notes
        .into_iter()
        .map(|n| {
            let start = local_at(n.start);
            Note {
                start: start as f32,
                len: (local_at(n.end) - start).max(1.0 / 960.0) as f32,
                pitch: n.pitch,
                vel: n.velocity,
                lyric: crate::lyrics::Lyric::new(&n.lyric),
                phoneme: crate::lyrics::Lyric::new(&n.alias),
                aria_id: (n.data != NoteData::default())
                    .then(|| part.insert_data(Arc::new(n.data))),
                ..Note::default()
            }
        })
        .collect();
    region.len_bars = len_bars;
    region.audio = None;
    p.song_rev += 1;
    s.tracks.select_only(ti, ri);
    s.bottom = crate::Bottom::Aria;
    s.aria_dock.reset_notes();
    s.status = Some(trf("Imported {} notes", &[&region.notes.len()]));
}

pub fn accept_drop(
    ctx: &egui::Context,
    pos: Option<egui::Pos2>,
    path: &Path,
    p: &mut Project,
    s: &mut UiState,
) -> bool {
    if s.aria.open
        && pos.zip(s.aria.window).is_some_and(|(pos, (layer, rect))| {
            rect.contains(pos) && ctx.layer_id_at(pos) == Some(layer)
        })
    {
        if path.is_dir() {
            choose_bank(path.to_path_buf(), p, s);
            return true;
        }
        if crate::aria_import::is_sequence(path) {
            import_sequence(path, p, s);
            return true;
        }
    }
    false
}

fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::CARD_BG)
        .stroke(theme::BORDER_STROKE)
        .corner_radius(8.0)
        .inner_margin(10.0)
}

pub fn show(ctx: &egui::Context, p: &mut Project, s: &mut UiState) {
    if !s.aria.open {
        s.aria.window = None;
        return;
    }
    let target = setup_target(p, s);
    let path = match target {
        Some((ti, ri)) => p.tracks[ti].regions[ri]
            .aria
            .as_ref()
            .and_then(|a| a.voicebank.clone()),
        None => s.aria.default_bank.clone(),
    };
    let state = &mut s.aria;
    let mut open = true;
    let mut picked = None;
    let mut sequence = None;
    let window = egui::Window::new(tr("Aria"))
        .id(egui::Id::unique("aria_voicebank"))
        .open(&mut open)
        .default_width(475.0)
        .frame(
            egui::Frame::window(&ctx.global_style())
                .fill(theme::CHROME_BG)
                .stroke(theme::BORDER_STROKE),
        )
        .show(ctx, |ui| {
            card().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(tr("Voicebank"));
                    if ui.button(tr("Choose Voicebank…")).clicked() {
                        picked = rfd::FileDialog::new().pick_folder();
                    }
                });
                ui.label(
                    egui::RichText::new(tr("Drop a voicebank folder here."))
                        .color(theme::TEXT_MUTED),
                );
                if let Some(path) = &path {
                    let label = path.to_string_lossy();
                    ui.add(egui::Label::new(label.as_ref()).truncate())
                        .on_hover_text(label.as_ref());
                    match state.banks.get(path) {
                        Some(Ok(bank)) => {
                            ui.horizontal(|ui| {
                                if let Some(texture) = state.portraits.get(path) {
                                    let size = texture.size_vec2();
                                    ui.image((texture.id(), size * (72.0 / size.x.max(size.y))));
                                }
                                ui.vertical(|ui| {
                                    ui.strong(&bank.name);
                                    if !bank.author.is_empty() {
                                        ui.label(trf("Author: {}", &[&bank.author]));
                                    }
                                    ui.label(trf("Phoneme aliases: {}", &[&bank.aliases().len()]));
                                });
                            });
                        }
                        Some(Err(e)) => {
                            ui.colored_label(
                                theme::ACCENT_AMBER,
                                trf("Cannot read {}: {}", &[&path.display(), e]),
                            );
                        }
                        None => {
                            ui.spinner();
                        }
                    }
                }
            });
            card().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(tr("Resampler"));
                    if ui.button(tr("Choose Resampler…")).clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_file() {
                            state.resampler.executable = Some(path);
                            state.errors.clear();
                        }
                    }
                    if state.resampler.executable.is_some() && ui.button(tr("Clear")).clicked() {
                        state.resampler.executable = None;
                        state.errors.clear();
                    }
                });
                if let Some(exe) = &state.resampler.executable {
                    let label = exe.to_string_lossy();
                    ui.add(egui::Label::new(label.as_ref()).truncate())
                        .on_hover_text(label.as_ref());
                } else {
                    ui.label(egui::RichText::new(tr("Native PSOLA")).color(theme::TEXT_MUTED));
                }
                ui.add(
                    egui::TextEdit::singleline(&mut state.resampler.flags)
                        .char_limit(128)
                        .hint_text(tr("Resampler flags")),
                );
            });
            card().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(tr("Sequence"));
                    if ui
                        .add_enabled(target.is_some(), egui::Button::new(tr("Import Sequence…")))
                        .clicked()
                    {
                        sequence = rfd::FileDialog::new()
                            .add_filter("UST / USTX", &["ust", "ustx"])
                            .pick_file();
                    }
                });
                if let Some((ti, ri)) = target {
                    ui.label(&p.tracks[ti].regions[ri].name);
                } else {
                    ui.label(tr("Select an Aria region to edit its notes."));
                }
            });
        });
    state.open = open;
    state.window = window
        .filter(|_| open)
        .map(|w| (w.response.layer_id, w.response.rect));
    if let Some(path) = picked {
        choose_bank(path, p, s);
    }
    if let Some(path) = sequence {
        import_sequence(&path, p, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_imported_phrase_keeps_its_tempo_and_plays_only_the_rendered_audio() {
        let bank = tempfile::tempdir().unwrap();
        crate::aria_voice::tests::fixture(bank.path());
        let ctx = egui::Context::default();
        let mut p = Project::empty();
        p.tempo = 120.0;
        let ti = p.add_track(TrackKind::Aria);
        p.selected_track = ti;
        p.tracks[ti]
            .regions
            .push(Region::new_midi("Verse", 1.0, 1.0));
        let mut s = UiState::new();
        set_bank(&mut p, (ti, 0), Some(bank.path().into()));
        s.aria.cache_dir = Some(bank.path().join("cache"));
        let ust = bank.path().join("verse.ust");
        std::fs::write(
            &ust,
            "\
[#SETTING]\nTempo=60\n[#0000]\nLength=240\nLyric=a\nNoteNum=60\n\
[#0001]\nLength=240\nLyric=a\nNoteNum=64\n[#TRACKEND]\n",
        )
        .unwrap();
        import_sequence(&ust, &mut p, &mut s);
        let r = &p.tracks[ti].regions[0];
        assert_eq!(r.notes.len(), 2);
        assert!((r.notes[1].start - 1.0).abs() < 1e-6);
        assert_eq!(r.aria.as_ref().unwrap().source_tempos[0].bpm, 60.0);
        assert_eq!(p.tempo, 120.0, "import does not change other tracks");
        let started = Instant::now();
        while p.tracks[ti].regions[0].audio.is_none() {
            poll(&ctx, &mut p, &mut s);
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{:?}",
                s.status
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!p.tracks[ti].regions[0].is_audio(), "notes remain editable");
        assert!(crate::engine_sync::song_notes_for_test(&p).is_empty());
        // A failed replacement cannot leave a previous take playing.
        p.tracks[ti].regions[0].notes[0].phoneme = crate::lyrics::Lyric::new("unknown");
        let started = Instant::now();
        while p.tracks[ti].regions[0].audio.is_some() {
            poll(&ctx, &mut p, &mut s);
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{:?}",
                s.status
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(s
            .status
            .as_ref()
            .is_some_and(|status| status.contains("unknown")));
        assert!(p.tracks[ti].regions[0].audio.is_none());
    }
}
