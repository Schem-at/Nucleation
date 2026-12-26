//! JSON at the edge of the type system: `{"a": 5}` in, `{"sum": 14}` out.
//!
//! [`IoType::value_from_json`] is strict. A value the port cannot represent is
//! an error, never silently truncated to the wires that happen to exist.

use super::{IoType, Value};
use serde_json::Value as Json;

fn integer(json: &Json) -> Option<i128> {
    match json {
        Json::Bool(b) => Some(i128::from(*b)),
        Json::Number(n) => n
            .as_u64()
            .map(i128::from)
            .or_else(|| n.as_i64().map(i128::from)),
        // Bit patterns read better in hex or binary.
        Json::String(s) => {
            let s = s.trim().replace('_', "");
            if let Some(hex) = s.strip_prefix("0x") {
                i128::from_str_radix(hex, 16).ok()
            } else if let Some(bin) = s.strip_prefix("0b") {
                i128::from_str_radix(bin, 2).ok()
            } else {
                s.parse().ok()
            }
        }
        _ => None,
    }
}

impl IoType {
    /// Convert a JSON value to a [`Value`] this type can encode.
    ///
    /// Integers may be numbers, booleans, or `"0x.."` / `"0b.."` strings;
    /// booleans may be `0` / `1`.
    pub fn value_from_json(&self, json: &Json) -> Result<Value, String> {
        let mismatch = || format!("{json} is not a valid {self:?}");
        match self {
            IoType::Boolean => match integer(json) {
                Some(0) => Ok(Value::Bool(false)),
                Some(1) => Ok(Value::Bool(true)),
                _ => Err(mismatch()),
            },
            IoType::UnsignedInt { bits } => {
                let n = integer(json).ok_or_else(mismatch)?;
                if n < 0 || (*bits < 64 && n >= 1i128 << bits) || n > i128::from(u64::MAX) {
                    return Err(format!("{n} is outside the unsigned {bits}-bit range"));
                }
                Ok(Value::U64(n as u64))
            }
            IoType::SignedInt { bits } => {
                let n = integer(json).ok_or_else(mismatch)?;
                let half = 1i128 << (*bits).clamp(1, 64).saturating_sub(1);
                if n < -half || n >= half {
                    return Err(format!("{n} is outside the signed {bits}-bit range"));
                }
                Ok(Value::I64(n as i64))
            }
            IoType::Float32 => json
                .as_f64()
                .map(|f| Value::F32(f as f32))
                .ok_or_else(mismatch),
            IoType::Ascii { chars } => {
                let s = json.as_str().ok_or_else(mismatch)?;
                if s.len() > *chars || !s.is_ascii() {
                    return Err(mismatch());
                }
                Ok(Value::String(s.to_string()))
            }
            IoType::BitArray { bits } => {
                let list = json.as_array().filter(|l| l.len() == *bits);
                list.ok_or_else(mismatch)?
                    .iter()
                    .map(|b| match integer(b) {
                        Some(0) => Ok(false),
                        Some(1) => Ok(true),
                        _ => Err(mismatch()),
                    })
                    .collect::<Result<_, _>>()
                    .map(Value::BitArray)
            }
            IoType::Array {
                element_type,
                length,
            } => {
                let list = json.as_array().filter(|l| l.len() == *length);
                list.ok_or_else(mismatch)?
                    .iter()
                    .map(|v| element_type.value_from_json(v))
                    .collect::<Result<_, _>>()
                    .map(Value::Array)
            }
            IoType::Matrix {
                element_type,
                rows,
                cols,
            } => {
                let row = IoType::Array {
                    element_type: element_type.clone(),
                    length: *cols,
                };
                let list = json.as_array().filter(|l| l.len() == *rows);
                list.ok_or_else(mismatch)?
                    .iter()
                    .map(|v| row.value_from_json(v))
                    .collect::<Result<_, _>>()
                    .map(Value::Array)
            }
            IoType::PixelBuffer { .. } | IoType::Struct { .. } => {
                Err(format!("{self:?} has no JSON form yet"))
            }
        }
    }
}

impl Value {
    /// The JSON form of this value.
    pub fn to_json(&self) -> Json {
        match self {
            Value::U32(v) => Json::from(*v),
            Value::U64(v) => Json::from(*v),
            Value::I32(v) => Json::from(*v),
            Value::I64(v) => Json::from(*v),
            Value::F32(v) => Json::from(*v),
            Value::Bool(v) => Json::from(*v),
            Value::String(v) => Json::from(v.clone()),
            Value::BitArray(v) => v.iter().map(|b| u8::from(*b)).collect(),
            Value::Bytes(v) => v.iter().copied().collect(),
            Value::Array(v) => v.iter().map(Value::to_json).collect(),
            Value::Struct(fields) => fields
                .iter()
                .map(|(name, v)| (name.clone(), v.to_json()))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn integers_are_range_checked_not_truncated() {
        let byte = IoType::UnsignedInt { bits: 8 };
        assert_eq!(byte.value_from_json(&json!(255)), Ok(Value::U64(255)));
        assert_eq!(byte.value_from_json(&json!("0xff")), Ok(Value::U64(255)));
        assert_eq!(byte.value_from_json(&json!("0b101")), Ok(Value::U64(5)));
        for bad in [json!(256), json!(-1), json!(1.5), json!(null), json!("x")] {
            assert!(byte.value_from_json(&bad).is_err(), "{bad}");
        }
        let word = IoType::UnsignedInt { bits: 64 };
        assert_eq!(
            word.value_from_json(&json!(u64::MAX)),
            Ok(Value::U64(u64::MAX))
        );
        let signed = IoType::SignedInt { bits: 4 };
        assert_eq!(signed.value_from_json(&json!(-8)), Ok(Value::I64(-8)));
        assert!(signed.value_from_json(&json!(8)).is_err());
    }

    #[test]
    fn values_round_trip_through_wires_and_json() {
        for (ty, json) in [
            (IoType::Boolean, json!(true)),
            (IoType::UnsignedInt { bits: 5 }, json!(19)),
            (IoType::SignedInt { bits: 5 }, json!(-3)),
            (IoType::Ascii { chars: 2 }, json!("ok")),
            (IoType::BitArray { bits: 3 }, json!([1, 0, 1])),
            (
                IoType::Array {
                    element_type: Box::new(IoType::UnsignedInt { bits: 2 }),
                    length: 3,
                },
                json!([3, 0, 1]),
            ),
        ] {
            let bits = ty.to_binary(&ty.value_from_json(&json).unwrap()).unwrap();
            assert_eq!(ty.from_binary(&bits).unwrap().to_json(), json, "{ty:?}");
        }
    }
}
