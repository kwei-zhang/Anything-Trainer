//! Value types a trainer reads and writes, and their text form.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
}

/// A decoded number. Integers fit in `i128` whatever their width and sign.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub enum Value {
    Int(i128),
    Float(f64),
}

impl Value {
    pub fn as_f64(self) -> f64 {
        match self {
            Value::Int(i) => i as f64,
            Value::Float(f) => f,
        }
    }
}

impl ValueType {
    pub const ALL: [ValueType; 10] = [
        ValueType::I8,
        ValueType::I16,
        ValueType::I32,
        ValueType::I64,
        ValueType::U8,
        ValueType::U16,
        ValueType::U32,
        ValueType::U64,
        ValueType::F32,
        ValueType::F64,
    ];

    pub const fn size(self) -> usize {
        match self {
            ValueType::I8 | ValueType::U8 => 1,
            ValueType::I16 | ValueType::U16 => 2,
            ValueType::I32 | ValueType::U32 | ValueType::F32 => 4,
            ValueType::I64 | ValueType::U64 | ValueType::F64 => 8,
        }
    }

    pub const fn is_float(self) -> bool {
        matches!(self, ValueType::F32 | ValueType::F64)
    }

    /// Games align values to their size; 8-byte values are often only 4-aligned.
    pub const fn default_alignment(self) -> usize {
        if self.size() > 4 { 4 } else { self.size() }
    }

    fn int_range(self) -> (i128, i128) {
        match self {
            ValueType::I8 => (i8::MIN as i128, i8::MAX as i128),
            ValueType::I16 => (i16::MIN as i128, i16::MAX as i128),
            ValueType::I32 => (i32::MIN as i128, i32::MAX as i128),
            ValueType::I64 => (i64::MIN as i128, i64::MAX as i128),
            ValueType::U8 => (0, u8::MAX as i128),
            ValueType::U16 => (0, u16::MAX as i128),
            ValueType::U32 => (0, u32::MAX as i128),
            ValueType::U64 => (0, u64::MAX as i128),
            ValueType::F32 | ValueType::F64 => (i128::MIN, i128::MAX),
        }
    }

    /// Parse user text into a number of this type, checking its range.
    pub fn parse(self, text: &str) -> Result<Value, String> {
        let t = text.trim();
        if t.is_empty() {
            return Err("Enter a value.".into());
        }
        if self.is_float() {
            let f: f64 = t.parse().map_err(|_| format!("'{t}' is not a number."))?;
            if !f.is_finite() {
                return Err(format!("'{t}' is not a finite number."));
            }
            return Ok(Value::Float(f));
        }
        let i = parse_int(t).ok_or_else(|| format!("'{t}' is not a whole number."))?;
        let (min, max) = self.int_range();
        if i < min || i > max {
            return Err(format!(
                "{t} is outside the range of {} ({min} to {max}).",
                self.label()
            ));
        }
        Ok(Value::Int(i))
    }

    /// Little-endian bytes for a value of this type. Out-of-range integers wrap.
    pub fn encode(self, value: Value) -> Vec<u8> {
        let i = match value {
            Value::Int(i) => i,
            Value::Float(f) => f as i128,
        };
        let f = value.as_f64();
        match self {
            ValueType::I8 => (i as i8).to_le_bytes().to_vec(),
            ValueType::I16 => (i as i16).to_le_bytes().to_vec(),
            ValueType::I32 => (i as i32).to_le_bytes().to_vec(),
            ValueType::I64 => (i as i64).to_le_bytes().to_vec(),
            ValueType::U8 => (i as u8).to_le_bytes().to_vec(),
            ValueType::U16 => (i as u16).to_le_bytes().to_vec(),
            ValueType::U32 => (i as u32).to_le_bytes().to_vec(),
            ValueType::U64 => (i as u64).to_le_bytes().to_vec(),
            ValueType::F32 => (f as f32).to_le_bytes().to_vec(),
            ValueType::F64 => f.to_le_bytes().to_vec(),
        }
    }

    /// Parse and encode in one step.
    pub fn encode_text(self, text: &str) -> Result<Vec<u8>, String> {
        self.parse(text).map(|v| self.encode(v))
    }

    /// Decode `bytes` (at least [`size`](Self::size) long).
    #[inline]
    pub fn decode(self, bytes: &[u8]) -> Value {
        macro_rules! int {
            ($t:ty) => {
                Value::Int(
                    <$t>::from_le_bytes(bytes[..size_of::<$t>()].try_into().unwrap()) as i128,
                )
            };
        }
        match self {
            ValueType::I8 => int!(i8),
            ValueType::I16 => int!(i16),
            ValueType::I32 => int!(i32),
            ValueType::I64 => int!(i64),
            ValueType::U8 => int!(u8),
            ValueType::U16 => int!(u16),
            ValueType::U32 => int!(u32),
            ValueType::U64 => int!(u64),
            ValueType::F32 => {
                Value::Float(f32::from_le_bytes(bytes[..4].try_into().unwrap()) as f64)
            }
            ValueType::F64 => Value::Float(f64::from_le_bytes(bytes[..8].try_into().unwrap())),
        }
    }

    /// Text form of `bytes` as this type.
    pub fn format(self, bytes: &[u8]) -> String {
        if bytes.len() < self.size() {
            return "??".into();
        }
        match self.decode(bytes) {
            Value::Int(i) => i.to_string(),
            Value::Float(f) => format_float(f, self == ValueType::F32),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ValueType::I8 => "Int8",
            ValueType::I16 => "Int16",
            ValueType::I32 => "Int32",
            ValueType::I64 => "Int64",
            ValueType::U8 => "UInt8",
            ValueType::U16 => "UInt16",
            ValueType::U32 => "UInt32",
            ValueType::U64 => "UInt64",
            ValueType::F32 => "Float",
            ValueType::F64 => "Double",
        }
    }
}

fn parse_int(t: &str) -> Option<i128> {
    let (neg, digits) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let magnitude = match digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        Some(hex) => i128::from_str_radix(hex, 16).ok()?,
        None => digits.parse::<i128>().ok()?,
    };
    Some(if neg { -magnitude } else { magnitude })
}

fn format_float(f: f64, single: bool) -> String {
    if f.is_nan() || f.is_infinite() {
        return f.to_string();
    }
    let digits = if single { 4 } else { 6 };
    let s = format!("{f:.digits$}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// Half the smallest step the user typed: "100" matches 99.5 to 100.5,
/// "100.25" matches 100.245 to 100.255.
pub fn float_tolerance(text: &str) -> f64 {
    let t = text.trim();
    let decimals = t
        .split_once('.')
        .map(|(_, frac)| frac.chars().take_while(char::is_ascii_digit).count())
        .unwrap_or(0);
    0.5 * 10f64.powi(-(decimals as i32))
}

/// Parse "0x1A2B" or "1A2B" as an address.
pub fn parse_address(text: &str) -> Result<u64, String> {
    let t = text.trim();
    let hex = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    u64::from_str_radix(hex, 16).map_err(|_| format!("'{t}' is not a hexadecimal address."))
}

pub fn format_address(addr: u64) -> String {
    format!("0x{addr:X}")
}

/// Parse space-separated hex bytes ("90 90 C3").
pub fn parse_hex_bytes(text: &str) -> Result<Vec<u8>, String> {
    let bytes: Result<Vec<u8>, String> = text
        .split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).map_err(|_| format!("'{b}' is not a hex byte.")))
        .collect();
    let bytes = bytes?;
    if bytes.is_empty() {
        return Err("Enter at least one byte, like 90 90.".into());
    }
    Ok(bytes)
}

pub fn format_hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_each_type() {
        for ty in ValueType::ALL {
            let bytes = ty.encode_text("100").unwrap();
            assert_eq!(bytes.len(), ty.size());
            assert_eq!(ty.format(&bytes), "100", "{ty:?}");
        }
        assert_eq!(
            ValueType::F32.format(&ValueType::F32.encode_text("12.5").unwrap()),
            "12.5"
        );
        assert_eq!(
            ValueType::I32.format(&ValueType::I32.encode_text("-7").unwrap()),
            "-7"
        );
        assert_eq!(
            ValueType::U16.format(&ValueType::U16.encode_text("0xFF").unwrap()),
            "255"
        );
    }

    #[test]
    fn rejects_out_of_range_and_junk() {
        assert!(ValueType::U8.parse("256").is_err());
        assert!(ValueType::U32.parse("-1").is_err());
        assert!(ValueType::I32.parse("1.5").is_err());
        assert!(ValueType::F32.parse("abc").is_err());
        assert!(ValueType::F64.parse("").is_err());
    }

    #[test]
    fn tolerance_follows_typed_decimals() {
        assert_eq!(float_tolerance("100"), 0.5);
        assert!((float_tolerance("100.25") - 0.005).abs() < 1e-12);
    }

    #[test]
    fn addresses_and_bytes() {
        assert_eq!(parse_address("0x7FF6A000").unwrap(), 0x7FF6_A000);
        assert_eq!(parse_address("1f").unwrap(), 0x1F);
        assert_eq!(format_address(0xABC), "0xABC");
        assert_eq!(parse_hex_bytes("90 90 c3").unwrap(), vec![0x90, 0x90, 0xC3]);
        assert_eq!(format_hex_bytes(&[0x0F, 0x1F]), "0F 1F");
        assert!(parse_hex_bytes("zz").is_err());
    }
}
