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
    // `{:.1}` rounds ties to even (1.25 -> "1.2"); JS `toFixed(1)` rounds them
    // up, so round by hand. `f64`'s `Display` already drops a trailing ".0".
    let rounded = (value * 10.0).round() / 10.0;
    format!("{rounded} {unit}")
}
