//! Formatting of byte counts as bundlephobia labels.

use bundle_size_core::format_size;

#[test]
fn bytes_below_a_thousand_are_shown_as_is() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(312), "312 B");
    assert_eq!(format_size(999), "999 B");
}

#[test]
fn a_thousand_bytes_switches_to_kb_but_divides_by_1024() {
    assert_eq!(format_size(1000), "1 kB");
}

#[test]
fn ties_round_half_up_like_js_to_fixed_not_half_to_even() {
    let one_point_two_five_kb = 1280;
    assert_eq!(format_size(one_point_two_five_kb), "1.3 kB");
}

#[test]
fn whole_numbers_have_no_trailing_zero_decimal() {
    assert_eq!(format_size(25600), "25 kB");
}

#[test]
fn kb_values_keep_one_decimal() {
    assert_eq!(format_size(25788), "25.2 kB");
    assert_eq!(format_size(294_470), "287.6 kB");
}

#[test]
fn a_million_bytes_switches_to_mb_and_divides_by_1024_squared() {
    assert_eq!(format_size(1_189_560), "1.1 MB");
}
