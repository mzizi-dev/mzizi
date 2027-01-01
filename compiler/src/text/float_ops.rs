/// `s.parse_float()` (RFC-0013 §10): an optional `-`, one or more ASCII digits, and an
/// optional `.` followed by one or more digits. No exponent, no leading `+`, no `inf` or
/// `nan`, so `"1."` and `".5"` are `None`. A number too large for a `float` is `None` too,
/// so a successful parse is always a finite `float`.
pub fn mz_text_parse_float(s: &str) -> Option<f64> {
    let body = match s.strip_prefix('-') {
        Some(rest) => rest,
        None => s,
    };
    let digits = |d: &str| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = match body.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (body, None),
    };
    if !digits(whole) || fraction.is_some_and(|f| !digits(f)) {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}
