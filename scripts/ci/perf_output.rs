use lekalo_ci::Result;
use std::fs;
use std::path::Path;

pub(super) fn round(value: f64, scale: f64) -> f64 {
    let scaled = value * scale;
    let floor = scaled.floor();
    let rounded = if scaled - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    };
    rounded / scale
}

pub(super) fn fixed(value: f64, places: usize) -> String {
    if value == 0.0 {
        return format!("{:.places$}", 0.0);
    }
    // JavaScript toFixed rounds exact decimal half ties away from zero.
    // Fused multiplication detects exact ties without treating a nearby
    // representable value as a tie when ordinary multiplication rounds.
    let magnitude = value.abs();
    let scale = 10_f64.powi(places as i32);
    let scaled = magnitude * scale;
    let exact_tie = scaled.fract() == 0.5 && magnitude.mul_add(scale, -scaled) == 0.0;
    let adjusted = if exact_tie {
        magnitude.next_up().copysign(value)
    } else {
        value
    };
    format!("{adjusted:.places$}")
}

pub(super) fn write(path: &Path, input: &str) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    Ok(fs::write(path, input)?)
}
