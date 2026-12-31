use crate::Result;

const OVERFLOW: &str = "exact scoring overflow";

// Reduced fraction with a strictly positive denominator.
#[derive(Clone, Copy)]
pub struct Ratio {
    num: i128,
    den: i128,
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a.rem_euclid(b));
    }
    a
}

impl Ratio {
    pub const ZERO: Self = Self { num: 0, den: 1 };
    pub const ONE: Self = Self { num: 1, den: 1 };

    fn reduced(num: i128, den: i128) -> Self {
        let factor = gcd(num, den);
        Self {
            num: num / factor,
            den: den / factor,
        }
    }

    // The JSON reader has already validated the number grammar.
    pub fn parse(raw: &str) -> Result<Self> {
        let (mantissa, exponent) = raw.split_once(['e', 'E']).unwrap_or((raw, "0"));
        let exponent = exponent.parse::<i32>().map_err(|_| OVERFLOW)?;
        let fractional = mantissa.split_once('.').map_or(0, |(_, tail)| tail.len());
        let digits = mantissa.replace('.', "");
        let significant = digits.trim_end_matches('0');
        if significant.is_empty() || significant == "-" {
            return Ok(Self::ZERO);
        }
        let num = significant.parse::<i128>().map_err(|_| OVERFLOW)?;
        let zeros = digits.len() - significant.len();
        let shift = exponent
            .checked_sub(i32::try_from(fractional).map_err(|_| OVERFLOW)?)
            .and_then(|n| n.checked_add(i32::try_from(zeros).ok()?))
            .ok_or(OVERFLOW)?;
        let scale = 10_i128.checked_pow(shift.unsigned_abs()).ok_or(OVERFLOW)?;
        if shift < 0 {
            Ok(Self::reduced(num, scale))
        } else {
            Ok(Self {
                num: num.checked_mul(scale).ok_or(OVERFLOW)?,
                den: 1,
            })
        }
    }

    pub fn positive(self) -> bool {
        self.num > 0
    }

    pub fn add(self, rhs: Self) -> Result<Self> {
        let common = gcd(self.den, rhs.den);
        let left = self.num.checked_mul(rhs.den / common).ok_or(OVERFLOW)?;
        let right = rhs.num.checked_mul(self.den / common).ok_or(OVERFLOW)?;
        let den = self.den.checked_mul(rhs.den / common).ok_or(OVERFLOW)?;
        Ok(Self::reduced(left.checked_add(right).ok_or(OVERFLOW)?, den))
    }

    pub fn sub(self, rhs: Self) -> Result<Self> {
        self.add(Self {
            num: rhs.num.checked_neg().ok_or(OVERFLOW)?,
            ..rhs
        })
    }

    pub fn mul(self, rhs: Self) -> Result<Self> {
        // Cancel across the two fractions before multiplying.
        let a = gcd(self.num, rhs.den);
        let b = gcd(rhs.num, self.den);
        Ok(Self {
            num: (self.num / a).checked_mul(rhs.num / b).ok_or(OVERFLOW)?,
            den: (self.den / b).checked_mul(rhs.den / a).ok_or(OVERFLOW)?,
        })
    }

    pub fn div(self, rhs: Self) -> Result<Self> {
        if !rhs.positive() {
            return Err("expected positive scoring divisor".into());
        }
        self.mul(Self {
            num: rhs.den,
            den: rhs.num,
        })
    }

    pub fn quality(self) -> Result<u8> {
        if !(0..=self.den).contains(&self.num) {
            return Err("score outside [0, 1]".into());
        }
        // Divide (100 * num + den / 2) by den one addition at a time.
        // Each sum is below twice i128::MAX, even at full precision.
        let den = self.den as u128;
        let mut remainder = den / 2;
        let mut score = 0;
        for _ in 0..100 {
            remainder += self.num as u128;
            if remainder >= den {
                remainder -= den;
                score += 1;
            }
        }
        Ok(score)
    }
}
