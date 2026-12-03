// Copyright (C) 2026 Bramble Office (bramble-apps/echoes-pro-studio), GPL-3.0.
// Adapted for Dōri from `bramble-apps/echoes-pro-studio` (`crates/lg-dsp/src/logicmap.rs`).
// SPDX-License-Identifier: GPL-3.0-or-later

//! Logic Pro / GarageBand saved float-block parameter mapping (`GAMETSPP` floats, index 0 =
//! `GAMETSPP+16`) to Dōri native FX and instrument parameter values.
//!
//! Each tied float maps through a [`Conv`] curve (linear, table, exponential, decibel, square,
//! or custom function) so imported Logic Pro / GarageBand plug-in parameters translate accurately
//! and round-trip without rounding untouched values.

/// How a Logic Pro float and a Dōri parameter value relate.
#[derive(Clone, Copy, Debug)]
pub enum Conv {
    /// The same number.
    Same,
    /// `douri = logic * mul + add`.
    Lin(f64, f64),
    /// A menu or switch: Dōri's index `i` is Logic's value `table[i]`.
    Table(&'static [f32]),
    /// An inverted switch (`Logic >= 0.5` maps to `0.0`, otherwise `1.0`).
    Not,
    /// A `0..=1` control on an exponential curve: `logic = lo * (hi / lo)^douri`.
    Exp(f64, f64),
    /// Logic's decibels to Dōri's linear gain factor.
    Db,
    /// A `0..=1` control on a square curve: `logic = k * douri^2`.
    Sq(f64),
    /// Any pair: `(logic -> douri, douri -> logic)`.
    Fn(fn(f64) -> f64, fn(f64) -> f64),
}

impl Conv {
    /// Converts a Logic Pro float value into the corresponding Dōri parameter value.
    pub fn to_target(self, x: f32) -> f32 {
        let d = x as f64;
        match self {
            Conv::Same => x,
            Conv::Lin(m, a) => (d * m + a) as f32,
            Conv::Table(t) => t
                .iter()
                .enumerate()
                .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
                .map_or(0.0, |(i, _)| i as f32),
            Conv::Not => {
                if x >= 0.5 {
                    0.0
                } else {
                    1.0
                }
            }
            Conv::Exp(lo, hi) => {
                if d <= 0.0 || lo <= 0.0 || hi <= 0.0 || (hi / lo - 1.0).abs() < f64::EPSILON {
                    0.0
                } else {
                    ((d / lo).ln() / (hi / lo).ln()) as f32
                }
            }
            Conv::Db => 10f64.powf(d / 20.0) as f32,
            Conv::Sq(k) => {
                if k <= 0.0 {
                    0.0
                } else {
                    (d.max(0.0) / k).sqrt() as f32
                }
            }
            Conv::Fn(f, _) => f(d) as f32,
        }
    }

    /// Converts a Dōri parameter value back into Logic Pro's float representation.
    pub fn to_logic(self, v: f32) -> f32 {
        let d = v as f64;
        let y = match self {
            Conv::Same => return v,
            Conv::Lin(m, a) => (d - a) / m,
            Conv::Table(t) => {
                return t
                    .get((v.round().max(0.0) as usize).min(t.len().saturating_sub(1)))
                    .copied()
                    .unwrap_or(0.0);
            }
            Conv::Not => return if v >= 0.5 { 0.0 } else { 1.0 },
            Conv::Exp(lo, hi) => lo * (hi / lo).powf(d),
            Conv::Db => {
                if d <= 0.0 {
                    -200.0
                } else {
                    20.0 * d.log10()
                }
            }
            Conv::Sq(k) => k * d * d,
            Conv::Fn(_, g) => g(d),
        };
        for digits in 1..=9 {
            let r = round_sig(y, digits) as f32;
            if self.to_target(r).to_bits() == v.to_bits() {
                return r;
            }
        }
        let r = y as f32;
        for c in [
            f32::from_bits(r.to_bits().wrapping_sub(1)),
            f32::from_bits(r.to_bits().wrapping_add(1)),
        ] {
            if self.to_target(c).to_bits() == v.to_bits() {
                return c;
            }
        }
        r
    }
}

fn round_sig(x: f64, digits: i32) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let e = digits - 1 - x.abs().log10().floor() as i32;
    let m = 10f64.powi(e);
    (x * m).round() / m
}

/// One tied float: Logic's block index, Dōri's parameter ID, and the conversion curve.
#[derive(Clone, Copy, Debug)]
pub struct Tie {
    pub at: usize,
    pub id: u32,
    pub conv: Conv,
}

/// Constructs a [`Tie`] with an explicit conversion curve.
pub const fn tie(at: usize, id: u32, conv: Conv) -> Tie {
    Tie { at, id, conv }
}

/// Constructs a [`Tie`] with an identity conversion ([`Conv::Same`]).
pub const fn same(at: usize, id: u32) -> Tie {
    Tie {
        at,
        id,
        conv: Conv::Same,
    }
}

/// A loaded Logic float block and the target parameter bit-patterns observed after load.
#[derive(Clone, Debug, Default)]
pub struct LogicBlock {
    block: Vec<f32>,
    seen: Vec<Option<u32>>,
}

impl LogicBlock {
    /// Applies Logic's float block to the target parameters via `set`, then records `get`.
    pub fn load(
        &mut self,
        ties: &[Tie],
        floats: &[f32],
        mut set: impl FnMut(u32, f32),
        get: impl Fn(u32) -> f32,
    ) {
        self.block = floats.to_vec();
        for t in ties {
            if let Some(&x) = floats.get(t.at) {
                set(t.id, t.conv.to_target(x));
            }
        }
        self.seen = ties
            .iter()
            .map(|t| floats.get(t.at).map(|_| get(t.id).to_bits()))
            .collect();
    }

    /// Reconstructs Logic's float block from `base` (or the originally loaded block), updating
    /// only ties whose values changed since load.
    pub fn save(&self, ties: &[Tie], base: &[f32], get: impl Fn(u32) -> f32) -> Option<Vec<f32>> {
        let mut out = if base.is_empty() {
            self.block.clone()
        } else {
            base.to_vec()
        };
        if out.is_empty() {
            return None;
        }
        for (k, t) in ties.iter().enumerate() {
            let v = get(t.id);
            if t.at >= out.len() || self.seen.get(k).copied().flatten() == Some(v.to_bits()) {
                continue;
            }
            out[t.at] = t.conv.to_logic(v);
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_round_trip_bit_for_bit() {
        let common: &[f32] = &[0.6, 37.7953, 15.0794, 100.0, 64.0, 645.0, 1150.0, 2.44];
        for (c, xs) in [
            (Conv::Lin(0.01, 0.0), common),
            (Conv::Lin(1.0 / 127.0, 0.0), common),
            (Conv::Lin(0.01, -0.5), common),
            (Conv::Exp(1.0, 10000.0), common),
            (Conv::Sq(1000.0), common),
            (Conv::Db, &[-84.0, -64.0, 0.0, 2.0, 6.5][..]),
        ] {
            for &x in xs {
                assert_eq!(
                    c.to_logic(c.to_target(x)).to_bits(),
                    x.to_bits(),
                    "{c:?} {x}"
                );
            }
        }
    }
}
