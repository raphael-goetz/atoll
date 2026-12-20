use serde_json::Value;

/// Encode the exact UTF-8 bytes used for a Kraken payload's BLAKE3 digest.
///
/// Objects are sorted recursively by the UTF-8 bytes of their unescaped keys.
/// Arrays keep their order. Strings keep their Unicode scalar values and use
/// compact `serde_json` escaping. There is no padding, BOM or trailing newline.
///
/// Integers in the JSON value model (signed or unsigned 64-bit) are exact
/// decimal integers. Integral binary64 values in that range use the same
/// spelling, including `0` for either sign of zero. All other numbers use
/// `serde_json`'s compact round-trip binary64 representation. Normalization
/// operates on the parsed value, so precision lost during parsing is final.
pub fn canonical_json(payload: &Value) -> serde_json::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    write_value(&mut bytes, payload)?;
    Ok(bytes)
}

fn write_value(out: &mut Vec<u8>, value: &Value) -> serde_json::Result<()> {
    match value {
        Value::Object(fields) => {
            // Even when another crate enables serde_json's preserve_order.
            let mut fields = fields.iter().collect::<Vec<_>>();
            fields.sort_unstable_by_key(|(key, _)| *key);
            out.push(b'{');
            for (index, (key, field)) in fields.into_iter().enumerate() {
                if index != 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key)?;
                out.push(b':');
                write_value(out, field)?;
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    out.push(b',');
                }
                write_value(out, item)?;
            }
            out.push(b']');
        }
        // Never convert an integer to f64. The exclusive upper bound is
        // exactly 2^64 because u64::MAX rounds up to that value as a float.
        Value::Number(number)
            if number.is_f64()
                && let Some(n) = number.as_f64()
                && n.fract() == 0.0
                && (i64::MIN as f64..(1_u128 << 64) as f64).contains(&n) =>
        {
            serde_json::to_writer(out, &(n as i128))?;
        }
        _ => serde_json::to_writer(out, value)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sorts_nested_objects_and_preserves_strings_and_arrays() -> serde_json::Result<()> {
        let value = serde_json::from_str(
            r#" { "z": [ { "b": " two  words\n", "a": "\u00e9" }, 1 ], "a\"": {} } "#,
        )?;
        let canonical = r#"{"a\"":{},"z":[{"a":"é","b":" two  words\n"},1]}"#;
        assert_eq!(canonical_json(&value)?, canonical.as_bytes());
        assert_eq!(
            canonical_json(&serde_json::from_str(canonical)?)?,
            canonical.as_bytes()
        );
        assert_ne!(
            canonical_json(&json!([1, 2]))?,
            canonical_json(&json!([2, 1]))?
        );
        Ok(())
    }

    #[test]
    fn equivalent_numeric_spellings_share_bytes() -> serde_json::Result<()> {
        let value = serde_json::from_str("[1,1.0,1e0,0,-0,-0.0,1.25,125e-2,1e18]")?;
        assert_eq!(
            canonical_json(&value)?,
            b"[1,1,1,0,0,0,1.25,1.25,1000000000000000000]"
        );
        Ok(())
    }

    #[test]
    fn preserves_integer_precision_and_float_boundaries() -> serde_json::Result<()> {
        let integers = json!([i64::MIN, 9007199254740993_u64, u64::MAX]);
        assert_eq!(
            canonical_json(&integers)?,
            b"[-9223372036854775808,9007199254740993,18446744073709551615]"
        );
        let end = (1_u128 << 64) as f64;
        assert_eq!(
            canonical_json(&json!(end.next_down()))?,
            b"18446744073709549568"
        );
        assert_eq!(
            canonical_json(&json!(i64::MIN as f64))?,
            b"-9223372036854775808"
        );
        for n in [
            end,
            (i64::MIN as f64).next_down(),
            f64::MAX,
            f64::from_bits(1),
        ] {
            let bytes = canonical_json(&json!(n))?;
            let decoded: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(decoded, json!(n));
            assert_eq!(canonical_json(&decoded)?, bytes);
        }
        Ok(())
    }
}
