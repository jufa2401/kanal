//! The C23 functions `fminimum_num`/`fmaximum_num` (and their `f` forms) for the TV's glibc 2.28, which predates them
//! (glibc 2.41). Rust (1.100.1 here) lowers `f64::min`/`f64::max` on armv7 Linux to these libm calls, so without them the
//! TV binary does not link. IEEE 754-2019 minimumNumber/maximumNumber: a NaN gives the other operand, -0 is below +0.
//! Written with comparisons only: a `.min()` in here would call itself. Exported under the C names on the TV (armv7
//! Linux) only; elsewhere they are plain functions for the tests.

// Only the TV links to them; elsewhere only the tests call them
#![cfg_attr(not(all(target_arch = "arm", target_os = "linux")), allow(dead_code))]

macro_rules! min_max {
    ($min:ident, $max:ident, $t:ty) => {
        #[cfg_attr(all(target_arch = "arm", target_os = "linux"), unsafe(no_mangle))]
        pub extern "C" fn $min(a: $t, b: $t) -> $t {
            if a.is_nan() {
                b
            } else if b.is_nan() || a < b || (a == b && a.is_sign_negative()) {
                a
            } else {
                b
            }
        }

        #[cfg_attr(all(target_arch = "arm", target_os = "linux"), unsafe(no_mangle))]
        pub extern "C" fn $max(a: $t, b: $t) -> $t {
            if a.is_nan() {
                b
            } else if b.is_nan() || a > b || (a == b && b.is_sign_negative()) {
                a
            } else {
                b
            }
        }
    };
}

min_max!(fminimum_num, fmaximum_num, f64);
min_max!(fminimum_numf, fmaximum_numf, f32);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_win_over_nan_and_negative_zero_is_smaller() {
        assert_eq!(fminimum_num(1.0, 2.0), 1.0);
        assert_eq!(fmaximum_num(1.0, 2.0), 2.0);
        assert_eq!(fminimum_num(f64::NAN, 3.0), 3.0);
        assert_eq!(fmaximum_num(3.0, f64::NAN), 3.0);
        assert!(fminimum_num(f64::NAN, f64::NAN).is_nan());
        assert!(fminimum_num(0.0, -0.0).is_sign_negative());
        assert!(fminimum_num(-0.0, 0.0).is_sign_negative());
        assert!(fmaximum_num(-0.0, 0.0).is_sign_positive());
        assert!(fmaximum_num(0.0, -0.0).is_sign_positive());
        assert_eq!(fminimum_numf(2.5, -1.0), -1.0);
        assert_eq!(fmaximum_numf(f32::NAN, -1.0), -1.0);
    }
}
