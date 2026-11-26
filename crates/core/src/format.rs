const KILOBYTE: u128 = 1024;
const MEGABYTE: u128 = 1024 * 1024;

/// Formats a byte count the way bundlephobia does: `312 B`, `25.2 kB`, `1.1 MB`.
///
/// Units switch at 1000 and 1 000 000 but divide by 1024 and 1024², like the
/// bundlephobia site. The result has one decimal, rounded half up, and none
/// when it would be `.0`.
///
/// # Examples
///
/// ```
/// use bundle_size_core::format_size;
///
/// assert_eq!(format_size(312), "312 B");
/// assert_eq!(format_size(25_788), "25.2 kB");
/// assert_eq!(format_size(1_189_560), "1.1 MB");
/// ```
#[must_use]
pub fn format_size(bytes: u64) -> String {
    if bytes < 1_000 {
        return format!("{bytes} B");
    }
    let (unit_size, unit) = if bytes < 1_000_000 {
        (KILOBYTE, "kB")
    } else {
        (MEGABYTE, "MB")
    };
    let tenths = rounded_half_up_tenths(u128::from(bytes), unit_size);
    let (whole, tenth) = (tenths / 10, tenths % 10);
    if tenth == 0 {
        format!("{whole} {unit}")
    } else {
        format!("{whole}.{tenth} {unit}")
    }
}

/// `bytes / unit_size` in tenths, rounded like JS `toFixed(1)`, where ties go
/// up; `{:.1}` would round them to even (1.25 becomes "1.2"). Integer math keeps
/// the result exact for every `u64`.
fn rounded_half_up_tenths(bytes: u128, unit_size: u128) -> u128 {
    (bytes * 10 + unit_size / 2) / unit_size
}
