//! Encoding of records inside the tree. Decoding never trusts a length.

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::types::*;

#[derive(Default)]
pub(crate) struct Enc(pub Vec<u8>);

impl Enc {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    /// LEB128.
    pub fn uint(&mut self, mut v: u64) -> &mut Self {
        while v >= 0x80 {
            self.0.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
        self
    }
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.raw(&v.to_le_bytes())
    }
    pub fn raw(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.uint(v.len() as u64).raw(v)
    }
    pub fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }
    pub fn origin(&mut self, v: Origin) -> &mut Self {
        self.u8(match v {
            Origin::User => 0,
            Origin::System => 1,
            Origin::Agent => 2,
            Origin::Application => 3,
        })
    }
    pub fn value(&mut self, v: &Value) -> &mut Self {
        match v {
            Value::None => self.u8(0),
            Value::Bool(b) => self.u8(1).u8(*b as u8),
            Value::Int(i) => self.u8(2).i64(*i),
            Value::Float(x) => self.u8(3).raw(&x.to_bits().to_le_bytes()),
            Value::Text(t) => self.u8(4).str(t),
            Value::Time(t) => self.u8(5).i64(*t),
            Value::Object(id) => self.u8(6).raw(&id.0),
            Value::Bytes(b) => self.u8(7).bytes(b),
            Value::List(items) => {
                self.u8(8).uint(items.len() as u64);
                for item in items {
                    self.value(item);
                }
                self
            }
        }
    }
}

pub(crate) struct Dec<'a>(pub &'a [u8]);

impl<'a> Dec<'a> {
    pub fn raw(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(Error::Corrupt)?;
        self.0 = tail;
        Ok(head)
    }
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (head, tail) = self.0.split_first_chunk::<N>().ok_or(Error::Corrupt)?;
        self.0 = tail;
        Ok(*head)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    pub fn uint(&mut self) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            if shift == 63 && b > 1 {
                return Err(Error::Corrupt);
            }
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(Error::Corrupt)
    }
    /// A count of items that take at least one byte each.
    pub fn count(&mut self) -> Result<usize> {
        let n = self.uint()?;
        if n > self.0.len() as u64 {
            return Err(Error::Corrupt);
        }
        Ok(n as usize)
    }
    pub fn u32(&mut self) -> Result<u32> {
        u32::try_from(self.uint()?).map_err(|_| Error::Corrupt)
    }
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.array()?))
    }
    pub fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.count()?;
        self.raw(n)
    }
    pub fn str(&mut self) -> Result<String> {
        core::str::from_utf8(self.bytes()?)
            .map(String::from)
            .map_err(|_| Error::Corrupt)
    }
    pub fn origin(&mut self) -> Result<Origin> {
        Ok(match self.u8()? {
            0 => Origin::User,
            1 => Origin::System,
            2 => Origin::Agent,
            3 => Origin::Application,
            _ => return Err(Error::Corrupt),
        })
    }
    pub fn value(&mut self) -> Result<Value> {
        self.nested(0)
    }
    fn nested(&mut self, depth: usize) -> Result<Value> {
        Ok(match self.u8()? {
            0 => Value::None,
            1 => Value::Bool(self.u8()? != 0),
            2 => Value::Int(self.i64()?),
            3 => Value::Float(f64::from_bits(u64::from_le_bytes(self.array()?))),
            4 => Value::Text(self.str()?),
            5 => Value::Time(self.i64()?),
            6 => Value::Object(ObjectId(self.array()?)),
            7 => Value::Bytes(self.bytes()?.to_vec()),
            8 if depth < MAX_VALUE_DEPTH => {
                let n = self.count()?;
                let mut items = Vec::new();
                for _ in 0..n {
                    items.push(self.nested(depth + 1)?);
                }
                Value::List(items)
            }
            _ => return Err(Error::Corrupt),
        })
    }
    pub fn end(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::Corrupt)
        }
    }
}

/// Depth of nested lists, 0 for a scalar.
pub(crate) fn value_depth(v: &Value) -> usize {
    match v {
        Value::List(items) => 1 + items.iter().map(value_depth).max().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn values_round_trip() {
        let v = Value::List(vec![
            Value::None,
            Value::Bool(true),
            Value::Int(i64::MIN),
            Value::Float(-0.5),
            Value::Text("Grüße".into()),
            Value::Time(1),
            Value::Object(ObjectId([7; 16])),
            Value::Bytes(vec![0, 255]),
            Value::List(vec![]),
        ]);
        let mut e = Enc::default();
        e.value(&v);
        let mut d = Dec(&e.0);
        assert_eq!(d.value().unwrap(), v);
        d.end().unwrap();
        for cut in 0..e.0.len() {
            assert!(Dec(&e.0[..cut]).value().is_err());
        }
    }

    #[test]
    fn integers_round_trip_and_reject_overflow() {
        for v in [0, 127, 128, u32::MAX as u64, u64::MAX] {
            let mut e = Enc::default();
            e.uint(v);
            assert_eq!(Dec(&e.0).uint().unwrap(), v);
        }
        assert!(Dec(&[0xff; 10]).uint().is_err());
    }
}
