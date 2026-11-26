#[test]
fn formats_like_bundlephobia() {
    for (bytes, label) in [
        (0, "0 B"),
        (312, "312 B"),
        (999, "999 B"),
        (1000, "1 kB"),   // ≥1000 switches to kB, but divides by 1024
        (1280, "1.3 kB"), // 1.25 → rounds half up (JS toFixed), not half to even
        (25600, "25 kB"), // no trailing ".0"
        (25788, "25.2 kB"),
        (294470, "287.6 kB"),
        (1189560, "1.1 MB"), // ≥1_000_000 switches to MB, divides by 1024²
    ] {
        assert_eq!(bundle_size_core::format_size(bytes), label, "{bytes} bytes");
    }
}
