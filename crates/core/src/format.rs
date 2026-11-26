/// Formats a byte count the way bundlephobia does: `312 B`, `25.2 kB`, `1.1 MB`.
///
/// Units switch at 1000 and 1 000 000 but divide by 1024 and 1024², like the
/// bundlephobia site.
pub fn format_size(bytes: u64) -> String {
    if bytes < 1_000 {
        return format!("{bytes} B");
    }
    let (value, unit) = if bytes < 1_000_000 {
        (bytes as f64 / 1024.0, "kB")
    } else {
        (bytes as f64 / (1024.0 * 1024.0), "MB")
    };
    format!("{} {unit}", round_half_up_to_one_decimal(value))
}

/// Rounds like JS `toFixed(1)`, where ties go up; `{:.1}` would round them to
/// even (1.25 becomes "1.2"). `f64`'s `Display` already drops a trailing ".0".
fn round_half_up_to_one_decimal(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}
