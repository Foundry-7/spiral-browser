//! Number-related utilities for JS values.

/// JS number precision: all numbers are IEEE-754 f64.
///
/// This module provides helpers for the ToUint32, ToInt32, and
/// ToIntegerOrInfinity abstract operations used by bitwise operators,
/// array indexing, and other spec algorithms.
/// ToInt32 (§7.1.5). Wraps a float into an i32 using the spec algorithm.
pub fn to_int32(n: f64) -> i32 {
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    let n = n.trunc();
    let n = n % 4_294_967_296.0; // 2^32
    let n = if n < 0.0 { n + 4_294_967_296.0 } else { n };
    // Cast to u32 first (safe because 0 <= n < 2^32), then reinterpret as i32.
    (n as u32) as i32
}

/// ToUint32 (§7.1.6). Wraps a float into a u32 using the spec algorithm.
pub fn to_uint32(n: f64) -> u32 {
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    let n = n.trunc();
    let n = n % 4_294_967_296.0;
    let n = if n < 0.0 { n + 4_294_967_296.0 } else { n };
    n as u32
}

/// Number.isNaN (§20.1.2.2). Unlike the global `isNaN`, this does NOT
/// coerce its argument — it only returns true for the NaN number value.
pub fn is_nan(n: f64) -> bool {
    n.is_nan()
}

/// Number.isFinite (§20.1.2.3).
pub fn is_finite(n: f64) -> bool {
    n.is_finite()
}

/// Number.isInteger (§20.1.2.3).
pub fn is_integer(n: f64) -> bool {
    n.is_finite() && n.trunc() == n
}

/// Number.isSafeInteger (§20.1.2.4).
pub fn is_safe_integer(n: f64) -> bool {
    is_integer(n) && n.abs() <= 9_007_199_254_740_991.0 // 2^53 - 1
}

/// Number::toString for radix 10 (§20.1.3 / §7.1.12.1): the
/// shortest round-trip decimal digits (taken from Rust's
/// shortest scientific rendering) laid out with the spec's
/// plain-vs-exponent thresholds (plain notation for decimal
/// point positions in (-6, 21], exponent outside).
pub fn format_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n < 0.0 {
            "-Infinity".to_string()
        } else {
            "Infinity".to_string()
        };
    }
    if n == 0.0 {
        return "0".to_string();
    }
    let negative = n < 0.0;
    let scientific = format!("{:e}", n.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("lower-exp rendering always carries an exponent");
    let exponent: i32 = exponent.parse().expect("exponent is an integer");
    let mut digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    let k = digits.len() as i32;
    // `digits × 10^(n-k) == value`, so `n == exponent + 1`.
    let n = exponent + 1;
    let sign = if negative { "-" } else { "" };
    if k <= n && n <= 21 {
        format!("{sign}{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let split = n as usize;
        format!("{sign}{}.{}", &digits[..split], &digits[split..])
    } else if -6 < n && n <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-n) as usize))
    } else if k == 1 {
        let e = n - 1;
        if e >= 0 {
            format!("{sign}{digits}e+{e}")
        } else {
            format!("{sign}{digits}e{e}")
        }
    } else {
        let e = n - 1;
        if e >= 0 {
            format!("{sign}{}.{}e+{e}", &digits[..1], &digits[1..])
        } else {
            format!("{sign}{}.{}e{e}", &digits[..1], &digits[1..])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_to_int32() {
        assert_eq!(to_int32(0.0), 0);
        assert_eq!(to_int32(1.0), 1);
        assert_eq!(to_int32(-1.0), -1);
        assert_eq!(to_int32(4_294_967_296.0), 0); // 2^32 wraps to 0
        assert_eq!(to_int32(f64::NAN), 0);
        assert_eq!(to_int32(f64::INFINITY), 0);
    }

    #[test]
    fn test_to_uint32() {
        assert_eq!(to_uint32(0.0), 0);
        assert_eq!(to_uint32(1.0), 1);
        assert_eq!(to_uint32(-1.0), 4_294_967_295); // wraps to 2^32 - 1
    }

    #[test]
    fn test_is_nan() {
        assert!(is_nan(f64::NAN));
        assert!(!is_nan(0.0));
    }

    #[test]
    fn test_is_integer() {
        assert!(is_integer(1.0));
        assert!(!is_integer(1.5));
        assert!(!is_integer(f64::NAN));
    }

    #[test]
    fn test_is_safe_integer() {
        assert!(is_safe_integer(9_007_199_254_740_991.0));
        assert!(!is_safe_integer(9_007_199_254_740_992.0));
    }

    #[test]
    fn test_format_number_js_rules() {
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(42.0), "42");
        assert_eq!(format_number(0.5), "0.5");
        assert_eq!(format_number(12.34), "12.34");
        assert_eq!(format_number(1e20), "100000000000000000000");
        assert_eq!(format_number(1e21), "1e+21");
        assert_eq!(format_number(1.5e21), "1.5e+21");
        assert_eq!(format_number(0.000001), "0.000001");
        assert_eq!(format_number(1e-7), "1e-7");
        assert_eq!(format_number(-1.5e-7), "-1.5e-7");
        assert_eq!(format_number(f64::NAN), "NaN");
        assert_eq!(format_number(f64::INFINITY), "Infinity");
        assert_eq!(format_number(f64::NEG_INFINITY), "-Infinity");
    }
}
