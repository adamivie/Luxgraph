//! Colour-order wizard (09-6, 09 C.3): the engine lights wire byte `k` of the first pixel of a
//! port (all other bytes 0), the user answers which colour they saw, and the answers in wire
//! order *are* the colour order. Nothing is written unless the answers form a permutation of
//! the IC's emitters.
//!
//! **Owner:** patch agent (M1e). Fully implemented (pure logic); the engine flow that lights
//! the bytes is the identify path (`OutputCmd::Identify` with a single-byte pattern).

use lux_ic::{ColorOrder, Emitter};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use thiserror::Error;

/// What the user saw when one wire byte was lit.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeenColor {
    /// Red.
    Red,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// White.
    White,
    /// Nothing lit.
    Nothing,
}

impl SeenColor {
    fn emitter(self) -> Option<Emitter> {
        match self {
            Self::Red => Some(Emitter::R),
            Self::Green => Some(Emitter::G),
            Self::Blue => Some(Emitter::B),
            Self::White => Some(Emitter::W),
            Self::Nothing => None,
        }
    }
}

/// Why the answers cannot be turned into an order.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum WizardError {
    /// Wrong number of answers for the IC (3 for RGB, 4 for RGBW).
    #[error("expected {expected} answers, got {got}")]
    Count {
        /// Bytes per pixel of the IC.
        expected: usize,
        /// Answers given.
        got: usize,
    },
    /// A colour was seen twice.
    #[error("{0:?} was seen for two different bytes")]
    Duplicate(SeenColor),
    /// A byte lit nothing (wiring fault, dead channel or wrong IC).
    #[error("byte {0} lit nothing")]
    Dark(usize),
    /// A colour the IC does not have (e.g. white on an RGB IC).
    #[error("{0:?} is not an emitter of this IC")]
    Foreign(SeenColor),
}

/// Turns the answers (index = wire byte) into a [`ColorOrder`] for an IC with `ic_emitters`
/// (`[R, G, B]` or `[R, G, B, W]`). RGB results use the named variants; anything with a white
/// channel is `Custom`.
///
/// # Errors
/// [`WizardError`] unless the answers are a permutation of `ic_emitters`.
pub fn order_from_answers(
    answers: &[SeenColor],
    ic_emitters: &[Emitter],
) -> Result<ColorOrder, WizardError> {
    if answers.len() != ic_emitters.len() {
        return Err(WizardError::Count {
            expected: ic_emitters.len(),
            got: answers.len(),
        });
    }
    let mut seq: SmallVec<[Emitter; 6]> = SmallVec::new();
    for (k, &a) in answers.iter().enumerate() {
        let e = a.emitter().ok_or(WizardError::Dark(k))?;
        if !ic_emitters.contains(&e) {
            return Err(WizardError::Foreign(a));
        }
        if seq.contains(&e) {
            return Err(WizardError::Duplicate(a));
        }
        seq.push(e);
    }
    use Emitter::{B, G, R};
    Ok(match seq.as_slice() {
        [R, G, B] => ColorOrder::Rgb,
        [R, B, G] => ColorOrder::Rbg,
        [G, R, B] => ColorOrder::Grb,
        [G, B, R] => ColorOrder::Gbr,
        [B, R, G] => ColorOrder::Brg,
        [B, G, R] => ColorOrder::Bgr,
        _ => ColorOrder::Custom(seq),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn seen(e: Emitter) -> SeenColor {
        match e {
            Emitter::R => SeenColor::Red,
            Emitter::G => SeenColor::Green,
            Emitter::B => SeenColor::Blue,
            Emitter::W => SeenColor::White,
            _ => SeenColor::Nothing,
        }
    }

    fn permutations(items: &[Emitter]) -> Vec<Vec<Emitter>> {
        if items.len() <= 1 {
            return vec![items.to_vec()];
        }
        let mut out = Vec::new();
        for i in 0..items.len() {
            let mut rest = items.to_vec();
            let x = rest.remove(i);
            for mut p in permutations(&rest) {
                p.insert(0, x);
                out.push(p);
            }
        }
        out
    }

    /// Truth table: for every one of the 6 RGB and 24 RGBW wire orders, lighting byte `k`
    /// shows `wire[k]`; the wizard recovers an order whose `wire_order` is exactly `wire`.
    #[test]
    fn truth_table_6_rgb_and_24_rgbw() {
        use Emitter::{B, G, R, W};
        for ic in [&[R, G, B][..], &[R, G, B, W][..]] {
            let perms = permutations(ic);
            assert_eq!(perms.len(), if ic.len() == 3 { 6 } else { 24 });
            for wire in perms {
                let answers: Vec<SeenColor> = wire.iter().map(|&e| seen(e)).collect();
                let order = order_from_answers(&answers, ic).unwrap();
                assert_eq!(order.wire_order(ic).as_slice(), wire.as_slice(), "{wire:?}");
                if ic.len() == 3 {
                    assert!(!matches!(order, ColorOrder::Custom(_)));
                }
            }
        }
    }

    #[test]
    fn non_permutations_write_nothing() {
        use Emitter::{B, G, R, W};
        use SeenColor::{Blue, Green, Nothing, Red, White};
        let rgb = [R, G, B];
        assert_eq!(
            order_from_answers(&[Red, Red, Blue], &rgb),
            Err(WizardError::Duplicate(Red))
        );
        assert_eq!(
            order_from_answers(&[Red, Nothing, Blue], &rgb),
            Err(WizardError::Dark(1))
        );
        assert_eq!(
            order_from_answers(&[Red, White, Blue], &rgb),
            Err(WizardError::Foreign(White))
        );
        assert_eq!(
            order_from_answers(&[Red, Green], &rgb),
            Err(WizardError::Count {
                expected: 3,
                got: 2
            })
        );
        assert!(order_from_answers(&[Green, Red, Blue, White], &[R, G, B, W]).is_ok());
    }
}
