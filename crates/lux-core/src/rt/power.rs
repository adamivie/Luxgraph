//! Power meters (04 §6.5): one [`PsuMeter`] per PSU, filled by the colour pass (Render) into
//! the readback's `MeterBlock.power`. Fixed-size and `Copy`.

/// One PSU's power meter of a frame (04 §6.5 `PsuMeter`).
///
/// For an estimate-only PSU (`Psu.enabled == false`, or an invalid rating) nothing is
/// limited: `out_a == est_a`, `limiting` is false and `gain_min` is the advisory gain the
/// limiter *would* apply (smoothed with `attack_ms` / `release_ms`, 04 §6.3).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct PsuMeter {
    /// PSU id (`PsuId` as u128).
    pub psu: u128,
    /// Estimated current before limiting, in A (quiescent included).
    pub est_a: f32,
    /// Estimated current after limiting (what is sent), in A.
    pub out_a: f32,
    /// Smallest gain over the PSU's zones, classes and port fuses, in `[0, 1]`.
    pub gain_min: f32,
    /// The limiter reduces this PSU's output (`gain_min < 1` on a limiting PSU).
    pub limiting: bool,
    /// Estimated power before limiting, in W (`est_a · voltage_v`).
    pub est_w: f32,
}
