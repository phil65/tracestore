//! Fast readers for the conversations coding agents keep on disk.
//!
//! Each agent has a module ([`antigravity`], [`claude`], [`codex`], [`opencode`], [`zed`]) whose
//! functions read its files into one [`Session`] / [`Message`] model. [`sessions`] has all of
//! them at once, in the places that [`stores`] finds. Nothing is cached or stored, and the
//! agents' files are only ever read. Filters and limits apply before anything is parsed that they can rule
//! out, and files are read in parallel (rayon's global pool).

mod de;
mod error;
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
pub use model::{
    Batch, Content, Message, MessageFilter, Part, Role, Session, UrlKind, Usage, UsageRow,
};
pub use stores::{Agent, Store, UnknownAgent, stores};
