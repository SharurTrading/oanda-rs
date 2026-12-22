//! The exact wire format of provider decimals, for `#[serde(with = "...")]`.
//!
//! `rust_decimal`'s own serde format depends on Cargo features that any crate in a build can turn
//! on for all of it, and some of them write floating-point numbers. Fields use this format instead:
//! it writes exact text, and reads exact text or a JSON number.

use rust_decimal::Decimal;

/// The wire format of a `Decimal` field.
pub(crate) mod required {
    use super::{Decimal, optional};
    use serde::{Deserializer, Serializer, de::Error as _};

    /// Write a string with the value's exact digits and scale.
    pub(crate) fn serialize<S: Serializer>(
        value: &Decimal,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    /// Read a decimal string or JSON number exactly, refusing null.
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Decimal, D::Error> {
        optional::deserialize(deserializer)?
            .ok_or_else(|| D::Error::custom("required decimal is null"))
    }
}

/// The wire format of an `Option<Decimal>` field.
pub(crate) mod optional {
    use super::{Decimal, parse_exact};
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    /// Write a string with the value's exact digits and scale, or null.
    #[expect(
        clippy::ref_option,
        reason = "serde passes a reference to the whole field"
    )]
    pub(crate) fn serialize<S: Serializer>(
        value: &Option<Decimal>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(value) => serializer.serialize_some(&format_args!("{value}")),
            None => serializer.serialize_none(),
        }
    }

    /// Read a decimal string or JSON number exactly, or null.
    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Decimal>, D::Error> {
        let value = Option::<serde_json::Value>::deserialize(deserializer)?;
        let raw = match value {
            None => return Ok(None),
            Some(serde_json::Value::Number(number)) => number.to_string(),
            Some(serde_json::Value::String(string)) => string,
            Some(_) => return Err(D::Error::custom("expected a decimal number or string")),
        };
        parse_exact(&raw).map(Some).map_err(D::Error::custom)
    }
}

/// Parse plain decimal text exactly, refusing any other spelling and any value that would round.
pub(crate) fn parse_exact(raw: &str) -> Result<Decimal, rust_decimal::Error> {
    // `Decimal` skips underscores and reads a second sign in a negative exponent.
    if !is_plain_decimal(raw) {
        return Err("expected plain decimal text".into());
    }
    if let Some((coefficient, _)) = raw.split_once(['e', 'E']) {
        Decimal::from_str_exact(coefficient)?;
        Decimal::from_scientific(raw)
    } else {
        Decimal::from_str_exact(raw)
    }
}

/// Whether `raw` is an optional sign, digits with at most one point, and an optional exponent
/// of `e` or `E`, an optional sign and digits.
fn is_plain_decimal(raw: &str) -> bool {
    let (coefficient, exponent) = match raw.split_once(['e', 'E']) {
        Some((coefficient, exponent)) => (coefficient, Some(exponent)),
        None => (raw, None),
    };
    let coefficient = strip_sign(coefficient);
    let (whole, fraction) = coefficient.split_once('.').unwrap_or((coefficient, ""));
    let coefficient_is_plain = match (whole, fraction) {
        ("", digits) | (digits, "") => is_digits(digits),
        (whole, fraction) => is_digits(whole) && is_digits(fraction),
    };
    coefficient_is_plain && exponent.is_none_or(|exponent| is_digits(strip_sign(exponent)))
}

fn strip_sign(text: &str) -> &str {
    text.strip_prefix(['+', '-']).unwrap_or(text)
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::{Decimal, optional, required};
    use serde_json::value::Serializer;

    #[test]
    fn a_value_is_written_as_text_with_its_sign_and_scale() -> Result<(), serde_json::Error> {
        let mut negative_zero = Decimal::new(0, 2);
        negative_zero.set_sign_negative(true);
        for (value, text) in [
            (Decimal::new(12_300, 4), "1.2300"),
            (Decimal::new(-5, 1), "-0.5"),
            (Decimal::ZERO, "0"),
            (negative_zero, "-0.00"),
            (Decimal::MAX, "79228162514264337593543950335"),
            (Decimal::MIN, "-79228162514264337593543950335"),
            (Decimal::new(1, 28), "0.0000000000000000000000000001"),
        ] {
            assert_eq!(required::serialize(&value, Serializer)?, text);
            assert_eq!(optional::serialize(&Some(value), Serializer)?, text);
        }
        Ok(())
    }

    #[test]
    fn an_absent_value_is_written_as_null() -> Result<(), serde_json::Error> {
        assert!(optional::serialize(&None, Serializer)?.is_null());
        Ok(())
    }
}
