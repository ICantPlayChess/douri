//! Aria edits MIDI notes and UTAU aliases, and plays back their background renders.
//!
//! The worker sends a phrase to [`aria_voice::render`] and caches the resulting WAV for
//! playback. Native PSOLA and UTAU timing-based stitching belong in that renderer; the
//! audio callback only plays the finished file.
use crate::aria_voice::{self, AriaNote, AriaPart, Resampler, Voicebank};
use crate::i18n::{tr, trf};
use crate::model::{Project, Region, TrackKind};
use crate::{theme, UiState};
use prowave_engine::AudioFile;
use std::collections::{HashMap, HashSet};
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

#[derive(Default)]
pub struct AriaState {
    pub open: bool,
    window: Option<(egui::LayerId, egui::Rect)>,
    default_bank: Option<PathBuf>,
    banks: HashMap<PathBuf, BankResult>,
    scanning: Option<(PathBuf, Receiver<BankResult>)>,
    // Only the local file picker sets the executable; project data never does.
    resampler: Resampler,
    cache_dir: Option<PathBuf>,
    renders: Vec<Render>,
    seen: HashMap<(usize, usize), (u64, Instant)>,
    errors: HashMap<u64, String>,
}

fn ordered_notes(r: &Region) -> Vec<usize> {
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

fn line_of(p: &Project, ti: usize, r: &Region, part: &AriaPart) -> Vec<AriaNote> {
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
            })
        })
        .collect()
}

fn poll_banks(ctx: &egui::Context, p: &Project, state: &mut AriaState) {
    let paths: HashSet<_> = p
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Aria)
        .flat_map(|t| &t.regions)
        .filter_map(|r| r.aria.as_ref()?.voicebank.clone())
        .chain(state.default_bank.clone())
        .collect();
    if let Some((path, rx)) = state.scanning.take() {
        match rx.try_recv() {
            Ok(result) => {
                state.banks.insert(path, result);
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
                    let _ = tx.send(Voicebank::load(&job).map(Arc::new));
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

fn cache_dir() -> PathBuf {
    crate::recent_files::config_dir()
        .map(|dir| dir.join("aria-utau-cache"))
        .unwrap_or_else(|| std::env::temp_dir().join(format!("douri-aria-{}", std::process::id())))
}

fn render_file(
    dir: &Path,
    bank: &Voicebank,
    config: &Resampler,
    line: &[AriaNote],
    key: u64,
) -> Result<AudioFile, String> {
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
    let stereo = aria_voice::render(bank, config, line)?;
    let temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    prowave_engine::write_wav(temp.path(), &stereo, aria_voice::RATE).map_err(|e| e.to_string())?;
    temp.persist(&path).map_err(|e| e.to_string())?;
    AudioFile::open(&path).map_err(|e| e.to_string())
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
            let Some(bank) = part
                .voicebank
                .as_ref()
                .and_then(|path| state.banks.get(path))
                .and_then(|result| result.as_ref().ok())
            else {
                continue;
            };
            let line = line_of(p, ti, region, part);
            if line.is_empty() {
                let region = &mut p.tracks[ti].regions[ri];
                if region.audio.take().is_some() {
                    if let Some(part) = &mut region.aria {
                        part.rendered = None;
                    }
                    p.song_rev += 1;
                }
                continue;
            }
            let key = aria_voice::fingerprint(bank, &state.resampler, &line);
            live_keys.insert(key);
            let since = previous
                .remove(&(ti, ri))
                .filter(|(old, _)| *old == key)
                .map_or_else(Instant::now, |(_, since)| since);
            state.seen.insert((ti, ri), (key, since));
            if part.rendered == Some(key) {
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
                    }
                    Err(_) => {}
                }
                continue;
            }
            if state.errors.contains_key(&key) || state.renders.iter().any(|j| j.key == key) {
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
            let bank = Arc::clone(bank);
            let config = state.resampler.clone();
            let repaint = ctx.clone();
            let dir = state.cache_dir.get_or_insert_with(cache_dir).clone();
            match std::thread::Builder::new()
                .name("douri-aria".into())
                .spawn(move || {
                    let _ = tx.send(render_file(&dir, &bank, &config, &line, key));
                    repaint.request_repaint();
                }) {
                Ok(_) => state.renders.push(Render { key, result }),
                Err(e) => {
                    s.status = Some(trf("Aria: cannot make the sound: {}", &[&e]));
                    state.errors.insert(key, e.to_string());
                }
            }
        }
    }
    state.errors.retain(|key, _| live_keys.contains(key));
    if state.scanning.is_some() || !state.renders.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

fn selected(p: &Project, s: &UiState) -> Option<(usize, usize)> {
    let (ti, ri) = s.tracks.selected?;
    let track = p.tracks.get(ti).filter(|t| t.kind == TrackKind::Aria)?;
    track.regions.get(ri)?.aria.as_ref()?;
    Some((ti, ri))
}

fn choose_bank(path: PathBuf, p: &mut Project, s: &mut UiState) {
    s.aria.banks.remove(&path);
    s.aria.errors.clear();
    s.aria.default_bank = Some(path.clone());
    if let Some((ti, ri)) = selected(p, s) {
        let r = &mut p.tracks[ti].regions[ri];
        if let Some(part) = &mut r.aria {
            if part.voicebank.as_ref() != Some(&path) {
                part.voicebank = Some(path);
                part.rendered = None;
                r.audio = None;
                p.song_rev += 1;
            }
        }
    }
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
        && path.is_dir()
    {
        choose_bank(path.to_path_buf(), p, s);
        true
    } else {
        false
    }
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
    let target = selected(p, s);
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
                ui.horizontal_wrapped(|ui| {
                    ui.strong(tr("Voicebank"));
                    if ui.button(tr("Choose Voicebank…")).clicked() {
                        picked = rfd::FileDialog::new().pick_folder();
                    }
                });
                ui.label(
                    egui::RichText::new(tr("Drop a UTAU voicebank folder here."))
                        .color(theme::TEXT_MUTED),
                );
                if let Some(path) = &path {
                    let label = path.to_string_lossy();
                    ui.add(egui::Label::new(label.as_ref()).truncate())
                        .on_hover_text(label.as_ref());
                    match state.banks.get(path) {
                        Some(Ok(bank)) => {
                            ui.strong(&bank.name);
                            if !bank.author.is_empty() {
                                ui.label(trf("Author: {}", &[&bank.author]));
                            }
                            if let Some(image) = &bank.image {
                                ui.label(trf("Image: {}", &[&image.display()]));
                            }
                            ui.collapsing(tr("Phoneme aliases"), |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("aria_aliases")
                                    .max_height(90.0)
                                    .show_rows(
                                        ui,
                                        ui.text_style_height(&egui::TextStyle::Body),
                                        bank.aliases().len(),
                                        |ui, rows| {
                                            for alias in
                                                bank.aliases().skip(rows.start).take(rows.len())
                                            {
                                                ui.label(alias);
                                            }
                                        },
                                    );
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
                    ui.label(egui::RichText::new(tr("Sample preview")).color(theme::TEXT_MUTED));
                }
                ui.add(
                    egui::TextEdit::singleline(&mut state.resampler.flags)
                        .char_limit(128)
                        .hint_text(tr("Resampler flags")),
                );
            });
            let Some((ti, ri)) = target else {
                ui.label(tr("Select an Aria region to edit its notes."));
                return;
            };
            let r = &mut p.tracks[ti].regions[ri];
            let notes = ordered_notes(r);
            if let Some(part) = r.aria.as_mut() {
                let mut changed = false;
                card().show(ui, |ui| {
                    ui.strong(&r.name);
                    if notes.is_empty() {
                        ui.label(tr("No notes yet: draw some in the Piano Roll."));
                        return;
                    }
                    let words: Vec<_> = part.legacy_lyrics.split_whitespace().collect();
                    let row_height = ui.spacing().interact_size.y;
                    egui::ScrollArea::vertical()
                        .id_salt(("aria_notes", ti, ri))
                        .max_height(220.0)
                        .show_rows(ui, row_height, notes.len(), |ui, rows| {
                            for i in rows {
                                let mut lyric = r.notes[notes[i]].lyric.as_str().to_owned();
                                let mut phoneme = r.notes[notes[i]].phoneme.as_str().to_owned();
                                let pitch = prowave_engine::plumbline::key_scale::note_name(
                                    i32::from(r.notes[notes[i]].pitch),
                                );
                                ui.push_id(i, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.add_sized([34.0, row_height], egui::Label::new(pitch));
                                        let width = ((ui.available_width()
                                            - ui.spacing().item_spacing.x)
                                            / 2.0)
                                            .max(50.0);
                                        if ui
                                            .add_sized(
                                                [width, row_height],
                                                egui::TextEdit::singleline(&mut lyric)
                                                    .char_limit(crate::lyrics::MAX_LYRIC)
                                                    .hint_text(
                                                        words
                                                            .get(i)
                                                            .copied()
                                                            .unwrap_or(tr("Lyric")),
                                                    ),
                                            )
                                            .changed()
                                        {
                                            r.notes[notes[i]].lyric =
                                                crate::lyrics::Lyric::new(&lyric);
                                            changed = true;
                                        }
                                        if ui
                                            .add_sized(
                                                [width, row_height],
                                                egui::TextEdit::singleline(&mut phoneme)
                                                    .char_limit(crate::lyrics::MAX_LYRIC)
                                                    .hint_text(tr("Phoneme alias")),
                                            )
                                            .changed()
                                        {
                                            r.notes[notes[i]].phoneme =
                                                crate::lyrics::Lyric::new(&phoneme);
                                            changed = true;
                                        }
                                    })
                                });
                            }
                        });
                    if let Some((key, _)) = state.seen.get(&(ti, ri)) {
                        if let Some(err) = state.errors.get(key) {
                            ui.colored_label(
                                theme::ACCENT_AMBER,
                                trf("Aria: cannot make the sound: {}", &[err]),
                            );
                        } else {
                            let label = if part.rendered == Some(*key) {
                                tr("Ready")
                            } else {
                                tr("Singing…")
                            };
                            ui.label(egui::RichText::new(label).color(theme::TEXT_MUTED));
                        }
                    }
                });
                if changed {
                    p.song_rev += 1;
                }
            }
        });
    state.open = open;
    state.window = window
        .filter(|_| open)
        .map(|w| (w.response.layer_id, w.response.rect));
    if let Some(path) = picked {
        choose_bank(path, p, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Note, RegionParams};

    #[test]
    fn a_voicebank_region_renders_off_thread_and_clears_when_notes_are_removed() {
        let bank = tempfile::tempdir().unwrap();
        crate::aria_voice::tests::fixture(bank.path());
        let ctx = egui::Context::default();
        let mut p = Project::empty();
        let ti = p.add_track(TrackKind::Aria);
        p.tracks[ti].regions.push(Region {
            name: "Verse".into(),
            start_bar: 1.0,
            len_bars: 1.0,
            notes: vec![Note {
                start: 0.0,
                len: 1.0,
                pitch: 60,
                vel: 90,
                ..Note::default()
            }],
            controls: Vec::new(),
            folder: None,
            audio: None,
            missing: None,
            params: RegionParams::default(),
            generated: None,
            aria: None,
        });
        let mut s = UiState::new();
        s.aria.default_bank = Some(bank.path().into());
        s.aria.cache_dir = Some(bank.path().join("cache"));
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
        p.tracks[ti].regions[0].notes.clear();
        poll(&ctx, &mut p, &mut s);
        assert!(p.tracks[ti].regions[0].audio.is_none());
    }
}
