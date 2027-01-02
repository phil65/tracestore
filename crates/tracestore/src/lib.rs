//! Fast readers for the conversations coding agents keep on disk.
//!
//! Each agent has a module ([`antigravity`], [`claude`], [`codex`], [`opencode`], [`zed`]) whose
//! functions read its files into one [`Session`] / [`Message`] model. [`sessions`] has all of
//! them at once, in the places that [`stores`] finds. Nothing is cached or stored, and the
//! agents' files are only ever read. Filters and limits apply before anything is parsed that they
//! can rule out, and files are read in parallel (rayon's global pool).
//!
//! Everything can be made JSON (`Serialize`): names as in the types, a part or content as an
//! object with a `type`. What isn't known is left out, as are the signatures of thoughts. Of a
//! file there are only the type and the size.
//!
//! Feature `jq`: [`sessions::query`] runs a jq filter on them. Feature `acp`: [`acp::replay`] has
//! a session as messages of the Agent Client Protocol.

#[cfg(feature = "acp")]
pub mod acp;
mod de;
mod error;
#[cfg(feature = "jq")]
mod jq;
mod json;
mod model;
mod sqlite;
mod stores;
mod text;

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod opencode;
pub mod sessions;
pub mod zed;

pub use error::{Error, ReadError};
#[cfg(feature = "jq")]
pub use jq::{Jq, JqError, Limits};
pub use model::{
    Author, Batch, Content, Message, MessageFilter, Part, Role, Session, UrlKind, Usage, UsageRow,
};
pub use stores::{Agent, Store, UnknownAgent, stores};
