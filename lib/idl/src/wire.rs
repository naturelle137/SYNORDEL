//! Encoding of values and message headers.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use synordel_sys::abi::{MESSAGE_MAX_BYTES, MESSAGE_MAX_HANDLES};
use synordel_sys::{
    Authority, Channel, Domain, Event, Handle, Interrupt, IoPorts, Lease, Memory, Message, Port,
    Thread, Timer,
};

use crate::error::{DecodeError, EncodeError, NoError};

/// Nesting of recursive types such as `Value`; bounds the stack a message can
/// make the receiver use.
pub const MAX_DEPTH: u32 = 32;

/// Ordinals of events have this bit.
pub const EVENT_BIT: u32 = 0x8000_0000;

pub mod status {
    pub const OK: u32 = 0;
    /// The declared error follows.
    pub const ERROR: u32 = 1;
    pub const UNKNOWN_METHOD: u32 = 2;
    /// The result could not be encoded.
    pub const NO_RESULT: u32 = 3;
}

/// First 16 bytes of every message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// 0 for events and oneway messages.
    pub transaction: u32,
    pub ordinal: u32,
    pub contract: u32,
    pub status: u32,
}

impl Header {
    pub const SIZE: usize = 16;

    /// Splits a message into its header and a decoder for the rest.
    pub fn read(bytes: &[u8]) -> Result<Header, DecodeError> {
        let mut decoder = Decoder::new(bytes, Vec::new());
        Ok(Header {
            transaction: decoder.u32()?,
            ordinal: decoder.u32()?,
            contract: decoder.u32()?,
            status: decoder.u32()?,
        })
    }
}

/// Collects the bytes and handles of one message.
#[derive(Debug)]
pub struct Encoder {
    message: Message,
    limit: usize,
    depth: u32,
}

impl Encoder {
    /// For a value of at most `limit` bytes without a header.
    pub fn new(limit: usize) -> Encoder {
        Encoder {
            message: Message::default(),
            limit,
            depth: 0,
        }
    }

    pub fn finish(self) -> Message {
        self.message
    }

    pub fn raw(&mut self, bytes: &[u8]) -> Result<(), EncodeError> {
        if bytes.len() > self.limit - self.message.bytes.len() {
            return Err(EncodeError::TooLarge);
        }
        self.message.bytes.extend_from_slice(bytes);
        Ok(())
    }

    pub fn u32(&mut self, value: u32) -> Result<(), EncodeError> {
        self.raw(&value.to_le_bytes())
    }

    fn count(&mut self, count: usize) -> Result<(), EncodeError> {
        self.u32(u32::try_from(count).map_err(|_| EncodeError::TooLarge)?)
    }

    fn handle(&mut self, handle: Handle) -> Result<(), EncodeError> {
        if self.message.handles.len() == MESSAGE_MAX_HANDLES {
            return Err(EncodeError::TooManyHandles);
        }
        self.message.handles.push(handle);
        Ok(())
    }

    /// Encloses a value of a recursive type.
    pub fn nested<R>(
        &mut self,
        encode: impl FnOnce(&mut Self) -> Result<R, EncodeError>,
    ) -> Result<R, EncodeError> {
        if self.depth == MAX_DEPTH {
            return Err(EncodeError::TooDeep);
        }
        self.depth += 1;
        let result = encode(self);
        self.depth -= 1;
        result
    }
}

/// Reads the values of one message.
#[derive(Debug)]
pub struct Decoder<'a> {
    bytes: &'a [u8],
    handles: vec::IntoIter<Handle>,
    depth: u32,
}

impl<'a> Decoder<'a> {
    /// Handles that are not taken are closed with the decoder.
    pub fn new(bytes: &'a [u8], handles: Vec<Handle>) -> Decoder<'a> {
        Decoder {
            bytes,
            handles: handles.into_iter(),
            depth: 0,
        }
    }

    pub fn raw(&mut self, length: usize) -> Result<&'a [u8], DecodeError> {
        let (taken, rest) = self
            .bytes
            .split_at_checked(length)
            .ok_or(DecodeError::Truncated)?;
        self.bytes = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let (taken, rest) = self
            .bytes
            .split_first_chunk()
            .ok_or(DecodeError::Truncated)?;
        self.bytes = rest;
        Ok(*taken)
    }

    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        self.array().map(u32::from_le_bytes)
    }

    /// Count of a list whose elements take at least `min_size` bytes each, or
    /// at least one handle if that is 0. Bounds the memory a list can claim.
    fn count(&mut self, min_size: usize) -> Result<usize, DecodeError> {
        let count = self.u32()? as usize;
        let possible = match min_size {
            0 => self.handles.len(),
            size => self.bytes.len() / size,
        };
        if count > possible {
            return Err(DecodeError::BadLength);
        }
        Ok(count)
    }

    fn handle(&mut self) -> Result<Handle, DecodeError> {
        self.handles.next().ok_or(DecodeError::MissingHandle)
    }

    /// Encloses a value of a recursive type.
    pub fn nested<R>(
        &mut self,
        decode: impl FnOnce(&mut Self) -> Result<R, DecodeError>,
    ) -> Result<R, DecodeError> {
        if self.depth == MAX_DEPTH {
            return Err(DecodeError::TooDeep);
        }
        self.depth += 1;
        let result = decode(self);
        self.depth -= 1;
        result
    }

    /// Must be called after the last value.
    pub fn finish(self) -> Result<(), DecodeError> {
        if self.bytes.is_empty() && self.handles.len() == 0 {
            Ok(())
        } else {
            Err(DecodeError::TrailingData)
        }
    }
}

/// Values that can be written. Implemented for owned types and, unless they
/// carry capabilities, for references.
pub trait Encode: Sized {
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError>;

    /// The elements of a list without their count.
    #[doc(hidden)]
    fn encode_all(
        items: impl ExactSizeIterator<Item = Self>,
        encoder: &mut Encoder,
    ) -> Result<(), EncodeError> {
        for item in items {
            item.encode(encoder)?;
        }
        Ok(())
    }
}

/// Values that can be read.
pub trait Decode: Sized {
    /// Fewest bytes a value can take. 0 only for types that always carry a
    /// handle.
    const MIN_SIZE: usize;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError>;

    /// `count` elements; the caller has checked the count.
    #[doc(hidden)]
    fn decode_all(decoder: &mut Decoder<'_>, count: usize) -> Result<Vec<Self>, DecodeError> {
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(Self::decode(decoder)?);
        }
        Ok(items)
    }
}

macro_rules! numbers {
    ($($name:ty),*) => {
        $(
            impl Encode for $name {
                #[inline]
                fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
                    encoder.raw(&self.to_le_bytes())
                }
            }
            impl Encode for &$name {
                #[inline]
                fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
                    (*self).encode(encoder)
                }
            }
            impl Decode for $name {
                const MIN_SIZE: usize = size_of::<$name>();
                #[inline]
                fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
                    decoder.array().map(<$name>::from_le_bytes)
                }
            }
        )*
    };
}
numbers!(u16, u32, u64, i32, i64, f32, f64);

/// Bytes get their own implementation because they come in bulk.
impl Encode for u8 {
    #[inline]
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.raw(&[self])
    }

    fn encode_all(
        items: impl ExactSizeIterator<Item = u8>,
        encoder: &mut Encoder,
    ) -> Result<(), EncodeError> {
        if items.len() > encoder.limit - encoder.message.bytes.len() {
            return Err(EncodeError::TooLarge);
        }
        encoder.message.bytes.extend(items);
        Ok(())
    }
}

impl Encode for &u8 {
    #[inline]
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        (*self).encode(encoder)
    }

    fn encode_all(
        items: impl ExactSizeIterator<Item = Self>,
        encoder: &mut Encoder,
    ) -> Result<(), EncodeError> {
        if items.len() > encoder.limit - encoder.message.bytes.len() {
            return Err(EncodeError::TooLarge);
        }
        encoder.message.bytes.extend(items);
        Ok(())
    }
}

impl Decode for u8 {
    const MIN_SIZE: usize = 1;

    #[inline]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        decoder.array().map(|[byte]| byte)
    }

    fn decode_all(decoder: &mut Decoder<'_>, count: usize) -> Result<Vec<Self>, DecodeError> {
        decoder.raw(count).map(<[u8]>::to_vec)
    }
}

impl Encode for bool {
    #[inline]
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        u8::from(self).encode(encoder)
    }
}

impl Encode for &bool {
    #[inline]
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        (*self).encode(encoder)
    }
}

impl Decode for bool {
    const MIN_SIZE: usize = 1;

    #[inline]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        match u8::decode(decoder)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::BadVariant),
        }
    }
}

impl Encode for &str {
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.count(self.len())?;
        encoder.raw(self.as_bytes())
    }
}

impl Encode for &String {
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_str().encode(encoder)
    }
}

impl Encode for String {
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_str().encode(encoder)
    }
}

impl Decode for String {
    const MIN_SIZE: usize = 4;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let length = decoder.count(1)?;
        let bytes = decoder.raw(length)?;
        core::str::from_utf8(bytes)
            .map(String::from)
            .map_err(|_| DecodeError::BadUtf8)
    }
}

impl<'a, T> Encode for &'a [T]
where
    &'a T: Encode,
{
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.count(self.len())?;
        <&T>::encode_all(self.iter(), encoder)
    }
}

impl<'a, T> Encode for &'a Vec<T>
where
    &'a T: Encode,
{
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_slice().encode(encoder)
    }
}

impl<T: Encode> Encode for Vec<T> {
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.count(self.len())?;
        T::encode_all(self.into_iter(), encoder)
    }
}

impl<T: Decode> Decode for Vec<T> {
    const MIN_SIZE: usize = 4;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let count = decoder.count(T::MIN_SIZE)?;
        T::decode_all(decoder, count)
    }
}

impl<T: Encode> Encode for Option<T> {
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.is_some().encode(encoder)?;
        self.map_or(Ok(()), |value| value.encode(encoder))
    }
}

impl<'a, T> Encode for &'a Option<T>
where
    &'a T: Encode,
{
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        self.as_ref().encode(encoder)
    }
}

impl<T: Decode> Decode for Option<T> {
    const MIN_SIZE: usize = 1;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        bool::decode(decoder)?
            .then(|| T::decode(decoder))
            .transpose()
    }
}

/// Fixed arrays have no count on the wire.
impl<T: Encode, const N: usize> Encode for [T; N] {
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        T::encode_all(self.into_iter(), encoder)
    }
}

impl<'a, T, const N: usize> Encode for &'a [T; N]
where
    &'a T: Encode,
{
    fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        <&T>::encode_all(self.iter(), encoder)
    }
}

impl<T: Decode + Copy + Default, const N: usize> Decode for [T; N] {
    const MIN_SIZE: usize = N * T::MIN_SIZE;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let mut items = [T::default(); N];
        for item in &mut items {
            *item = T::decode(decoder)?;
        }
        Ok(items)
    }
}

/// Result of methods without one.
impl Encode for () {
    fn encode(self, _: &mut Encoder) -> Result<(), EncodeError> {
        Ok(())
    }
}

impl Decode for () {
    const MIN_SIZE: usize = 0;

    fn decode(_: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Ok(())
    }
}

/// Never sent, so receiving one is a violation.
impl Decode for NoError {
    const MIN_SIZE: usize = 1;

    fn decode(_: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Err(DecodeError::BadVariant)
    }
}

macro_rules! capabilities {
    ($($name:ty),*) => {
        $(
            impl Encode for $name {
                fn encode(self, encoder: &mut Encoder) -> Result<(), EncodeError> {
                    encoder.handle(self.into())
                }
            }
            impl Decode for $name {
                const MIN_SIZE: usize = 0;
                fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
                    decoder.handle().map(Self::from)
                }
            }
        )*
    };
}
capabilities!(
    Handle, Authority, Channel, Domain, Event, Interrupt, IoPorts, Lease, Memory, Port, Thread,
    Timer
);

/// Writes header and values of one message.
pub(crate) fn message(
    header: Header,
    encode: impl FnOnce(&mut Encoder) -> Result<(), EncodeError>,
) -> Result<Message, EncodeError> {
    let mut encoder = Encoder::new(MESSAGE_MAX_BYTES);
    let Header {
        transaction,
        ordinal,
        contract,
        status,
    } = header;
    for field in [transaction, ordinal, contract, status] {
        encoder.u32(field)?;
    }
    encode(&mut encoder)?;
    Ok(encoder.finish())
}

/// A single value as a message without a header, as on startup channels.
pub fn encode_message(value: impl Encode) -> Result<Message, EncodeError> {
    let mut encoder = Encoder::new(MESSAGE_MAX_BYTES);
    value.encode(&mut encoder)?;
    Ok(encoder.finish())
}

/// Reverse of [`encode_message`].
pub fn decode_message<T: Decode>(message: Message) -> Result<T, DecodeError> {
    let mut decoder = Decoder::new(&message.bytes, message.handles);
    let value = T::decode(&mut decoder)?;
    decoder.finish()?;
    Ok(value)
}

/// Largest value accepted by [`to_bytes`].
pub const MAX_VALUE_BYTES: usize = 16 * 1024 * 1024;

/// A value without capabilities as bytes, for files and bundle entries.
/// Capabilities in it are closed and reported as `TooManyHandles`.
pub fn to_bytes(value: impl Encode) -> Result<Vec<u8>, EncodeError> {
    let mut encoder = Encoder::new(MAX_VALUE_BYTES);
    value.encode(&mut encoder)?;
    let message = encoder.finish();
    if !message.handles.is_empty() {
        return Err(EncodeError::TooManyHandles);
    }
    Ok(message.bytes)
}

/// Reverse of [`to_bytes`].
pub fn from_bytes<T: Decode>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut decoder = Decoder::new(bytes, Vec::new());
    let value = T::decode(&mut decoder)?;
    decoder.finish()?;
    Ok(value)
}
