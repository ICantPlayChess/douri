//! Project data for Aria's vocal setup and note-local expression curves.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phonemizer {
    #[default]
    Auto,
    JaVcv,
    JaCvvc,
    EnArpasing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parameter {
    Velocity,
    Expression,
    Air,
    Character,
    Attack,
    PitchBend,
}

impl Parameter {
    pub const ALL: [Self; 6] = [
        Self::Velocity,
        Self::Expression,
        Self::Air,
        Self::Character,
        Self::Attack,
        Self::PitchBend,
    ];
    pub const EXPRESSION: [Self; 4] = [Self::Expression, Self::Air, Self::Character, Self::Attack];

    pub fn range(self) -> (f32, f32) {
        match self {
            Self::Velocity => (1.0, 127.0),
            Self::Expression | Self::Attack => (0.0, 200.0),
            Self::Air => (0.0, 100.0),
            Self::Character => (-100.0, 100.0),
            Self::PitchBend => (-1_200.0, 1_200.0),
        }
    }

    pub fn default_value(self) -> f32 {
        match self {
            Self::Expression | Self::Attack | Self::Velocity => 100.0,
            _ => 0.0,
        }
    }

    pub fn expression_index(self) -> Option<usize> {
        Self::EXPRESSION.iter().position(|&p| p == self)
    }

    pub fn clamp(self, value: f32) -> f32 {
        let (low, high) = self.range();
        if value.is_finite() {
            value.clamp(low, high)
        } else {
            self.default_value()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub phonemizer: Phonemizer,
    pub voice_color: String,
    pub expressions: [Option<f32>; 4],
}

impl Settings {
    pub fn value(&self, parameter: Parameter) -> f32 {
        parameter
            .expression_index()
            .and_then(|i| self.expressions[i])
            .map_or_else(|| parameter.default_value(), |v| parameter.clamp(v))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    #[serde(rename = "l")]
    Linear,
    #[serde(rename = "i")]
    EaseIn,
    #[serde(rename = "o")]
    EaseOut,
    #[serde(rename = "io")]
    EaseInOut,
}

impl Shape {
    fn interpolate(self, phase: f32) -> f32 {
        use std::f32::consts::{FRAC_PI_2, PI};
        match self {
            Self::Linear => phase,
            Self::EaseIn => 1.0 - (phase * FRAC_PI_2).cos(),
            Self::EaseOut => (phase * FRAC_PI_2).sin(),
            Self::EaseInOut => (1.0 - (phase * PI).cos()) * 0.5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Position as a fraction of note duration. Negative pitch points anticipate the note.
    pub at: f32,
    pub value: f32,
    #[serde(default)]
    pub shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vibrato {
    pub length: f32,
    pub period: f32,
    pub depth: f32,
    #[serde(alias = "in")]
    pub fade_in: f32,
    #[serde(alias = "out")]
    pub fade_out: f32,
    #[serde(alias = "shift")]
    pub phase: f32,
    pub drift: f32,
    #[serde(alias = "vol_link")]
    pub volume_link: f32,
}

impl Default for Vibrato {
    fn default() -> Self {
        Self {
            length: 0.0,
            period: 175.0,
            depth: 25.0,
            fade_in: 10.0,
            fade_out: 10.0,
            phase: 0.0,
            drift: 0.0,
            volume_link: 0.0,
        }
    }
}

impl Vibrato {
    fn wave(self, progress: f32, duration: f32) -> (f32, f32) {
        let span = self.length.clamp(0.0, 100.0) * 0.01;
        let from = 1.0 - span;
        if span <= 0.0 || !(from..=1.0).contains(&progress) {
            return (0.0, 0.0);
        }
        let phase = (progress - from) / span;
        let in_fade = self.fade_in.clamp(0.0, 100.0) * 0.01;
        let out_fade = self.fade_out.clamp(0.0, 100.0) * 0.01;
        let gain = (phase / in_fade.max(0.0001))
            .min((1.0 - phase) / out_fade.max(0.0001))
            .min(1.0);
        let cycles = (progress - from) * duration * 1000.0 / self.period.clamp(10.0, 2000.0)
            + self.phase * 0.01;
        ((cycles * std::f32::consts::TAU).sin(), gain)
    }

    pub fn cents(self, progress: f32, duration: f32) -> f32 {
        let (wave, gain) = self.wave(progress, duration);
        (wave + self.drift.clamp(-100.0, 100.0) * 0.01) * self.depth.clamp(0.0, 200.0) * gain
    }

    pub fn gain(self, progress: f32, duration: f32) -> f32 {
        let (wave, gain) = self.wave(progress, duration);
        let link = self.volume_link.clamp(-100.0, 100.0) * 0.01;
        1.0 + wave * gain * link * 0.5
    }
}

pub const MAX_CURVE_POINTS: usize = 4_096;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoteData {
    pub voice_color: Option<String>,
    pub expressions: [Option<f32>; 4],
    /// UTAU's consonant velocity is independent of MIDI velocity.
    pub consonant_velocity: Option<f32>,
    /// Per-note `oto.ini` preutterance override in milliseconds (`None` = use voicebank `oto.ini`).
    pub preutterance: Option<f32>,
    /// Per-note `oto.ini` overlap override in milliseconds (`None` = use voicebank `oto.ini`).
    pub overlap: Option<f32>,
    pub modulation: Option<f32>,
    pub vibrato: Vibrato,
    pub tuning: f32,
    pub curves: [Vec<Point>; 6],
}

impl NoteData {
    pub fn points(&self, parameter: Parameter) -> &[Point] {
        &self.curves[parameter as usize]
    }

    pub fn put_point(&mut self, parameter: Parameter, at: f32, value: f32) {
        let points = &mut self.curves[parameter as usize];
        let point = Point {
            at,
            value: parameter.clamp(value),
            shape: Shape::Linear,
        };
        match points.binary_search_by(|p| p.at.total_cmp(&at)) {
            Ok(i) => points[i] = point,
            Err(i) if points.len() < MAX_CURVE_POINTS => points.insert(i, point),
            // Keep the existing time resolution when a very dense curve is scrubbed.
            Err(i) => {
                let i = i.min(points.len() - 1);
                points[i].value = point.value;
            }
        }
    }

    pub fn normalize(&mut self) {
        if !self.tuning.is_finite() {
            self.tuning = 0.0;
        }
        if let Some(pre) = self.preutterance {
            self.preutterance = pre.is_finite().then(|| pre.clamp(0.0, 2_000.0));
        }
        if let Some(ovl) = self.overlap {
            self.overlap = ovl.is_finite().then(|| ovl.clamp(-1_000.0, 1_000.0));
        }
        let default = Vibrato::default();
        for (value, fallback) in [
            (&mut self.vibrato.length, default.length),
            (&mut self.vibrato.period, default.period),
            (&mut self.vibrato.depth, default.depth),
            (&mut self.vibrato.fade_in, default.fade_in),
            (&mut self.vibrato.fade_out, default.fade_out),
            (&mut self.vibrato.phase, default.phase),
            (&mut self.vibrato.drift, default.drift),
            (&mut self.vibrato.volume_link, default.volume_link),
        ] {
            if !value.is_finite() {
                *value = fallback;
            }
        }
        for p in Parameter::ALL {
            let points = &mut self.curves[p as usize];
            points.retain(|p| p.at.is_finite() && p.value.is_finite());
            points.truncate(MAX_CURVE_POINTS);
            for point in points.iter_mut() {
                point.at = point
                    .at
                    .clamp(if p == Parameter::PitchBend { -8.0 } else { 0.0 }, 1.0);
                point.value = p.clamp(point.value);
            }
            points.sort_by(|a, b| a.at.total_cmp(&b.at));
            points.dedup_by(|a, b| a.at == b.at);
        }
    }

    pub fn value(&self, parameter: Parameter, progress: f32, base: f32) -> f32 {
        let base = parameter
            .expression_index()
            .and_then(|i| self.expressions[i])
            .unwrap_or(base);
        let points = self.points(parameter);
        let i = points.partition_point(|p| p.at <= progress);
        let value = match (i.checked_sub(1).and_then(|i| points.get(i)), points.get(i)) {
            (Some(a), Some(b)) => {
                let phase = a.shape.interpolate((progress - a.at) / (b.at - a.at));
                a.value + (b.value - a.value) * phase
            }
            (Some(p), None) | (None, Some(p)) => p.value,
            (None, None) => base,
        };
        parameter.clamp(value)
    }

    pub fn cents(&self, progress: f32, duration: f32) -> f32 {
        self.tuning.clamp(-1_200.0, 1_200.0)
            + self.value(Parameter::PitchBend, progress, 0.0)
            + self.vibrato.cents(progress, duration)
    }

    pub fn crop(&mut self, lo: f32, hi: f32) {
        for parameter in Parameter::ALL {
            let points = &mut self.curves[parameter as usize];
            if points.is_empty() {
                continue;
            }
            let span = hi - lo;
            let mut source = NoteData::default();
            source.curves[parameter as usize] = std::mem::take(points);
            let at_lo = source.value(parameter, lo, 0.0);
            let at_hi = source.value(parameter, hi, 0.0);
            *points = source.curves[parameter as usize]
                .drain(..)
                .filter(|p| p.at > lo && p.at < hi)
                .map(|p| Point {
                    at: (p.at - lo) / span,
                    ..p
                })
                .collect();
            points.insert(
                0,
                Point {
                    at: 0.0,
                    value: at_lo,
                    shape: Shape::Linear,
                },
            );
            points.push(Point {
                at: 1.0,
                value: at_hi,
                shape: Shape::Linear,
            });
        }
        let start = 1.0 - self.vibrato.length.clamp(0.0, 100.0) * 0.01;
        self.vibrato.length = ((hi - start.max(lo)) / (hi - lo)).clamp(0.0, 1.0) * 100.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tempo {
    /// Beat in the imported sequence, before conforming its timing to the project.
    pub beat: f64,
    pub bpm: f64,
}
