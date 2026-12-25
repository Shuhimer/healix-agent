//! The session protocol and everything needed to speak it: transports, a
//! multiplexing client and a link that survives connection loss.
pub mod client;
pub mod link;
pub mod proto;
pub mod transport;

pub use client::{Client, Subscription};
pub use link::{Feed, Link, LinkOptions, LinkState};
pub use proto::{Event, Filter, Hello, Role, RpcError, in_words};
pub use transport::{ConnectError, Connector, ErrorKind};
