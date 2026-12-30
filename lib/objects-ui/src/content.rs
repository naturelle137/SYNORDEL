//! Contents of objects as text and pictures.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::Size;
use synordel_appkit::contracts::content::fetch;
use synordel_appkit::contracts::image::ImageDecoder;
use synordel_appkit::contracts::image::image_decoder::{DecodeError, ImageInfo};
use synordel_appkit::contracts::storage::{StoreError, VersionId, data_object};
use synordel_appkit::ui::Picture;
use synordel_appkit::ui::gfx::Image;
use synordel_appkit::{Explain, Kit, Link};
use synordel_i18n::Locale;
use synordel_idl::CallError;
use synordel_rt::Memory;

use crate::texts::Texts;

/// Why something cannot be shown.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    Store(CallError<StoreError>),
    /// More than the application takes.
    TooLarge,
    /// The bytes are no text.
    NotText,
    /// The picture has a format nobody here can read.
    Unsupported,
    Damaged,
    /// The decoder ended while it had this picture.
    Decoder,
}

impl From<CallError<StoreError>> for Problem {
    fn from(error: CallError<StoreError>) -> Self {
        Problem::Store(error)
    }
}

impl Explain for Problem {
    fn explain(&self, locale: Locale) -> String {
        let t = Texts::new(locale);
        match self {
            Problem::Store(error) => return error.explain(locale),
            Problem::TooLarge => t.problem_too_large(),
            Problem::NotText => t.problem_not_text(),
            Problem::Unsupported => t.problem_unsupported(),
            Problem::Damaged => t.problem_damaged(),
            Problem::Decoder => t.problem_decoder(),
        }
        .into()
    }
}

/// Largest file of a picture.
const MAX_FILE: u64 = 128 << 20;

/// Bytes of a version, of the head for `None`.
pub async fn bytes(
    object: &data_object::Client,
    version: Option<VersionId>,
    limit: u64,
) -> Result<Vec<u8>, Problem> {
    let (data, size) = fetch(object, version, limit).await?;
    let data = data.ok_or(Problem::TooLarge)?;
    let mut bytes = vec![0; size as usize];
    let read = data.read(0, &mut bytes);
    read.map_err(|_| Problem::Store(CallError::Disconnected))?;
    Ok(bytes)
}

/// Text of a version. Bytes that are no text are refused, because writing them
/// back would change them.
pub async fn text(
    object: &data_object::Client,
    version: Option<VersionId>,
    limit: u64,
) -> Result<String, Problem> {
    let bytes = bytes(object, version, limit).await?;
    String::from_utf8(bytes).map_err(|_| Problem::NotText)
}

/// The beginning of a text, for previews and excerpts.
pub async fn beginning(object: &data_object::Client, length: u32) -> Result<String, Problem> {
    let bytes = object.read(0, length).await?;
    match core::str::from_utf8(&bytes) {
        Ok(text) => Ok(text.into()),
        // The cut may go through a character.
        Err(error) if error.valid_up_to() + 4 > bytes.len() => {
            let good = &bytes[..error.valid_up_to()];
            Ok(String::from_utf8_lossy(good).into_owned())
        }
        Err(_) => Err(Problem::NotText),
    }
}

/// The decoders of an application, its grants `decoder` and `decoder-jpeg`.
#[derive(Clone)]
pub struct Decoders {
    png: Link<ImageDecoder>,
    jpeg: Link<ImageDecoder>,
}

impl Decoders {
    pub fn new(kit: &Kit) -> Decoders {
        Decoders {
            png: kit.link("decoder"),
            jpeg: kit.link("decoder-jpeg"),
        }
    }

    /// By what the file begins with, not by the kind of the object: a name can
    /// be wrong.
    fn of(&self, file: &Memory) -> &Link<ImageDecoder> {
        let mut start = [0; 2];
        match file.read(0, &mut start) {
            Ok(()) if start == [0xFF, 0xD8] => &self.jpeg,
            _ => &self.png,
        }
    }
}

/// A picture a decoder has read.
#[derive(Clone, Debug)]
pub struct Decoded {
    pub picture: Picture,
    pub info: ImageInfo,
    /// Rows of the file that are there; fewer than its height if it is damaged.
    pub rows: u32,
}

impl Decoded {
    pub fn is_complete(&self) -> bool {
        self.rows >= self.info.size.height
    }
}

/// Has a picture decoded, made smaller to fit into `limit` device pixels.
pub async fn decode(
    decoders: &Decoders,
    object: &data_object::Client,
    version: Option<VersionId>,
    limit: Option<Size>,
) -> Result<Decoded, Problem> {
    let (data, size) = fetch(object, version, MAX_FILE).await?;
    let data = data.ok_or(Problem::TooLarge)?;
    // Not repeated: a picture that ends the decoder would do it again.
    let client = decoders.of(&data).client().await;
    let client = client.ok_or(Problem::Decoder)?;
    let answer = client.decode(data, size, limit).await;
    let decoded = answer.map_err(|error| match error {
        CallError::Service(DecodeError::Unsupported) => Problem::Unsupported,
        CallError::Service(DecodeError::Damaged) => Problem::Damaged,
        CallError::Service(DecodeError::TooLarge) => Problem::TooLarge,
        _ => Problem::Decoder,
    })?;
    let picture = picture(decoded.pixels, decoded.size)?;
    Ok(Decoded {
        picture: Rc::new(picture),
        info: decoded.info,
        rows: decoded.rows,
    })
}

/// Largest picture taken from a decoder; it promises no more.
const MAX_PIXELS: u64 = 48 << 20;

fn picture(memory: Memory, size: Size) -> Result<Image, Problem> {
    let count = u64::from(size.width) * u64::from(size.height);
    // The decoder is not trusted with more than the colours.
    let available = memory.size().map_err(|_| Problem::Decoder)? as u64;
    if count > MAX_PIXELS || available / 4 < count {
        return Err(Problem::Decoder);
    }
    let count = count as usize;
    let mut pixels = Vec::new();
    let room = pixels.try_reserve_exact(count);
    room.map_err(|_| Problem::TooLarge)?;
    let mut part = vec![0; 64 << 10];
    let mut offset = 0;
    while pixels.len() < count {
        let length = ((count - pixels.len()) * 4).min(part.len());
        let read = memory.read(offset, &mut part[..length]);
        read.map_err(|_| Problem::Decoder)?;
        let read = part[..length].as_chunks::<4>().0;
        pixels.extend(read.iter().map(|pixel| u32::from_le_bytes(*pixel)));
        offset += length;
    }
    Image::from_pixels(size.width, size.height, pixels).ok_or(Problem::Decoder)
}
