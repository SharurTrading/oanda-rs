//! Exact decoding for provider fields that may be JSON numbers or decimal strings.

use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, de::Error as _};

pub(crate) fn optional_number_or_string<'de, D>(
    deserializer: D,
) -> Result<Option<Decimal>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let raw = match value {
        None => return Ok(None),
        Some(serde_json::Value::Number(number)) => number.to_string(),
        Some(serde_json::Value::String(string)) => string,
        Some(_) => return Err(D::Error::custom("expected a decimal number or string")),
    };
    parse_exact(&raw).map(Some).map_err(D::Error::custom)
}

pub(crate) fn number_or_string<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Decimal, D::Error> {
    optional_number_or_string(deserializer)?
        .ok_or_else(|| D::Error::custom("required decimal is null"))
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
