use core::fmt;
use core::marker::PhantomData;

use synordel_sys::{Channel, Handle, Result};

use crate::client::ClientCore;
use crate::error::{DecodeError, EncodeError};
use crate::server::Connection;
use crate::wire::{Decode, Decoder, Encode, Encoder};

/// Implemented by the marker type of every contract.
pub trait Contract: Sized + 'static {
    /// Full name such as `synordel.storage.ObjectStore`, as in manifests.
    const NAME: &'static str;
    const VERSION: u32;
    /// Hash of name and version, part of every message.
    const ID: u32;
    type Client: From<Channel> + Clone + AsRef<ClientCore>;
    type EventSender: for<'a> From<&'a Connection<Self>>;
}

macro_rules! end {
    ($(#[$attribute:meta])* $name:ident) => {
        $(#[$attribute])*
        pub struct $name<C> {
            channel: Channel,
            contract: PhantomData<fn() -> C>,
        }

        impl<C: Contract> $name<C> {
            pub fn into_channel(self) -> Channel {
                self.channel
            }
        }

        /// The channel is trusted to speak `C`; if it does not, the first
        /// message is refused.
        impl<C: Contract> From<Channel> for $name<C> {
            fn from(channel: Channel) -> Self {
                Self { channel, contract: PhantomData }
            }
        }

        impl<C: Contract> From<$name<C>> for Handle {
            fn from(end: $name<C>) -> Handle {
                end.channel.into()
            }
        }

        impl<C: Contract> fmt::Debug for $name<C> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}<{}>({:?})", stringify!($name), C::NAME, self.channel.raw())
            }
        }

        impl<C: Contract> Encode for $name<C> {
            fn encode(self, encoder: &mut Encoder) -> core::result::Result<(), EncodeError> {
                self.channel.encode(encoder)
            }
        }

        impl<C: Contract> Decode for $name<C> {
            const MIN_SIZE: usize = 0;
            fn decode(decoder: &mut Decoder<'_>) -> core::result::Result<Self, DecodeError> {
                Channel::decode(decoder).map(Self::from)
            }
        }
    };
}

end! {
    /// `client<C>`: the capability to call a service. May move between
    /// threads and domains; [`ClientEnd::into_client`] makes it usable.
    ClientEnd
}
end! {
    /// `server<C>`: the capability to answer calls, for the generated `serve`.
    ServerEnd
}

impl<C: Contract> ClientEnd<C> {
    pub fn into_client(self) -> C::Client {
        self.channel.into()
    }
}

impl<C: Contract> ServerEnd<C> {
    pub fn into_connection(self) -> Connection<C> {
        self.into()
    }
}

/// Both ends of a new connection.
pub fn pair<C: Contract>() -> Result<(ClientEnd<C>, ServerEnd<C>)> {
    let (client, server) = Channel::create()?;
    Ok((client.into(), server.into()))
}
