//! Brent's root finder, a line-by-line port of SciPy's `brentq` (scipy/optimize/Zeros/brentq.c).
//!
//! The Python reference pricing solves the power and Shin margins with `scipy.optimize.brentq`;
//! using the same iteration here keeps the Rust roots identical to the reference, not merely close.

/// SciPy's default relative tolerance, `4 * f64::EPSILON`.
pub const DEFAULT_RTOL: f64 = 4.0 * f64::EPSILON;
/// SciPy's default iteration limit.
pub const DEFAULT_MAX_ITER: usize = 100;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BrentError {
    #[error("f(a) and f(b) must have different signs")]
    SameSign,
    #[error("failed to converge after {0} iterations")]
    NoConvergence(usize),
}

/// Finds a root of `f` in `[xa, xb]`.
pub fn brentq<F: Fn(f64) -> f64>(f: F, xa: f64, xb: f64, xtol: f64) -> Result<f64, BrentError> {
    brentq_with(f, xa, xb, xtol, DEFAULT_RTOL, DEFAULT_MAX_ITER)
}

pub fn brentq_with<F: Fn(f64) -> f64>(
    f: F,
    xa: f64,
    xb: f64,
    xtol: f64,
    rtol: f64,
    max_iter: usize,
) -> Result<f64, BrentError> {
    let mut xpre = xa;
    let mut xcur = xb;
    let mut xblk = 0.0;
    let mut fblk = 0.0;
    let mut spre = 0.0;
    let mut scur = 0.0;
    let mut fpre = f(xpre);
    let mut fcur = f(xcur);
    if fpre == 0.0 {
        return Ok(xpre);
    }
    if fcur == 0.0 {
        return Ok(xcur);
    }
    if fpre.is_sign_negative() == fcur.is_sign_negative() {
        return Err(BrentError::SameSign);
    }
    for _ in 0..max_iter {
        if fpre != 0.0 && fcur != 0.0 && fpre.is_sign_negative() != fcur.is_sign_negative() {
            xblk = xpre;
            fblk = fpre;
            spre = xcur - xpre;
            scur = spre;
        }
        if fblk.abs() < fcur.abs() {
            xpre = xcur;
            xcur = xblk;
            xblk = xpre;
            fpre = fcur;
            fcur = fblk;
            fblk = fpre;
        }
        let delta = (xtol + rtol * xcur.abs()) / 2.0;
        let sbis = (xblk - xcur) / 2.0;
        if fcur == 0.0 || sbis.abs() < delta {
            return Ok(xcur);
        }
        if spre.abs() > delta && fcur.abs() < fpre.abs() {
            let stry = if xpre == xblk {
                -fcur * (xcur - xpre) / (fcur - fpre)
            } else {
                let dpre = (fpre - fcur) / (xpre - xcur);
                let dblk = (fblk - fcur) / (xblk - xcur);
                -fcur * (fblk * dblk - fpre * dpre) / (dblk * dpre * (fblk - fpre))
            };
            if 2.0 * stry.abs() < spre.abs().min(3.0 * sbis.abs() - delta) {
                spre = scur;
                scur = stry;
            } else {
                spre = sbis;
                scur = sbis;
            }
        } else {
            spre = sbis;
            scur = sbis;
        }
        xpre = xcur;
        fpre = fcur;
        if scur.abs() > delta {
            xcur += scur;
        } else {
            xcur += if sbis > 0.0 { delta } else { -delta };
        }
        fcur = f(xcur);
    }
    Err(BrentError::NoConvergence(max_iter))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_sqrt_two() {
        let root = brentq(|x| x * x - 2.0, 0.0, 2.0, 1e-14).unwrap();
        assert!((root - 2f64.sqrt()).abs() < 1e-13);
    }

    #[test]
    fn rejects_bracket_without_sign_change() {
        assert_eq!(
            brentq(|x| x * x + 1.0, -1.0, 1.0, 1e-12),
            Err(BrentError::SameSign)
        );
    }

    #[test]
    fn returns_endpoint_root() {
        assert_eq!(brentq(|x| x - 1.0, 1.0, 3.0, 1e-12), Ok(1.0));
    }
}
