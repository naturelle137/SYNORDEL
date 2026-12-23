use core::fmt;

/// Why a store operation failed. The first seven match `StoreError` of
/// `contracts/storage.sidl`; the rest only occur while mounting or for limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotFound,
    /// The state the caller relied on has changed (stale base version, branch
    /// exists, undo of something that was modified since).
    Conflict,
    /// Not allowed in this state, e.g. erasing an object outside Recovery.
    Denied,
    NoSpace,
    /// Data on the device does not match its checksum or structure.
    Corrupt,
    /// An argument violates a limit or a rule.
    Invalid,
    /// The device failed, or an earlier failure left the outcome of a commit
    /// unknown; the store refuses writes until it is mounted again.
    Device,
    /// The transaction changes more metadata than fits its memory budget.
    TooLarge,
    /// No store on this device.
    NotAStore,
    /// Written by a newer version of Synordel.
    Unsupported,
}

pub type Result<T> = core::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::NotFound => "not found",
            Error::Conflict => "conflicts with a newer state",
            Error::Denied => "not allowed in this state",
            Error::NoSpace => "no space left",
            Error::Corrupt => "damaged data",
            Error::Invalid => "invalid argument",
            Error::Device => "device error",
            Error::TooLarge => "transaction too large",
            Error::NotAStore => "not a Synordel store",
            Error::Unsupported => "unsupported format version",
        })
    }
}

impl core::error::Error for Error {}

impl From<crate::io::IoError> for Error {
    fn from(_: crate::io::IoError) -> Self {
        Error::Device
    }
}
