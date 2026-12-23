use core::convert::Infallible;
use core::fmt;

use synordel_sys::Error;

/// Error type of methods that declare none.
pub type NoError = Infallible;

/// Why a value could not be written into a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// More than a message can hold; bulk data belongs into `memory`.
    TooLarge,
    TooManyHandles,
    /// Recursive type nested deeper than [`crate::wire::MAX_DEPTH`].
    TooDeep,
}

/// What is wrong with received bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    /// A list or string claims to be longer than the message.
    BadLength,
    BadUtf8,
    /// Unknown value of an enum, union, bool or option.
    BadVariant,
    TooDeep,
    MissingHandle,
    /// Bytes or handles are left over.
    TrailingData,
    /// Header does not fit the contract.
    BadHeader,
}

/// Why a call failed. `E` is the error declared by the method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallError<E = NoError> {
    /// The service answered with its declared error.
    Service(E),
    /// The service has ended or closed the connection. Whether it carried
    /// out the call is unknown.
    Disconnected,
    /// The service is older and does not know the method.
    Unsupported,
    /// The service could not send its result, e.g. because it is too large.
    NoResult,
    /// Arguments do not fit into a message; nothing was sent.
    Encode(EncodeError),
    /// The reply violates the contract.
    Decode(DecodeError),
    /// The kernel refused the message; `Full` means the other side is slow.
    Kernel(Error),
}

/// Error of oneway messages and events.
pub type SendError = CallError<NoError>;

impl<E> CallError<E> {
    /// The declared error, if that is what happened.
    pub fn service(self) -> Option<E> {
        match self {
            CallError::Service(error) => Some(error),
            _ => None,
        }
    }

    /// True if a new connection may help.
    pub fn is_disconnected(&self) -> bool {
        matches!(self, CallError::Disconnected)
    }

    /// Converts the declared error and keeps the others.
    pub fn map<F>(self, convert: impl FnOnce(E) -> F) -> CallError<F> {
        match self {
            CallError::Service(error) => CallError::Service(convert(error)),
            CallError::Disconnected => CallError::Disconnected,
            CallError::Unsupported => CallError::Unsupported,
            CallError::NoResult => CallError::NoResult,
            CallError::Encode(error) => CallError::Encode(error),
            CallError::Decode(error) => CallError::Decode(error),
            CallError::Kernel(error) => CallError::Kernel(error),
        }
    }
}

impl SendError {
    /// As the error of a method that declares one.
    pub fn widen<E>(self) -> CallError<E> {
        self.map(|never| match never {})
    }
}

impl<E> From<EncodeError> for CallError<E> {
    fn from(error: EncodeError) -> Self {
        CallError::Encode(error)
    }
}

impl<E> From<DecodeError> for CallError<E> {
    fn from(error: DecodeError) -> Self {
        CallError::Decode(error)
    }
}

impl<E> From<Error> for CallError<E> {
    fn from(error: Error) -> Self {
        match error {
            Error::PeerClosed => CallError::Disconnected,
            error => CallError::Kernel(error),
        }
    }
}

/// Why serving a connection ended early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServeError {
    /// The client violated the contract.
    Malformed(DecodeError),
    Kernel(Error),
}

macro_rules! display_as_debug {
    ($($name:ident),*) => {
        $(
            impl fmt::Display for $name {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    fmt::Debug::fmt(self, f)
                }
            }
            impl core::error::Error for $name {}
        )*
    };
}
display_as_debug!(EncodeError, DecodeError, ServeError);

impl<E: fmt::Debug> fmt::Display for CallError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl<E: fmt::Debug> core::error::Error for CallError<E> {}
