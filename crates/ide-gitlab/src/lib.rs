//! GitLab through its REST API v4 (and GraphQL where REST would need a request per commit):
//! gitlab.com and self-hosted instances, with a personal access token or an OAuth token.
//!
//! The crate talks HTTP only; where the token is kept, and which account a project uses, is
//! the host's business (`ide-host`'s `gitlab` module). Every call is async and cancel-safe:
//! dropping the future abandons the request.

mod account;
mod api;
mod client;
mod links;
#[cfg(feature = "mock")]
pub mod mock;
mod model;
pub mod oauth;
mod remote;
mod review;
mod suggestion;
mod trace;

pub use account::{Account, AccountList, AuthMethod, Credential, pick_account};
pub use api::*;
pub use client::{Client, Connection, ca_roots, normalize_server, repository_url_on};
pub use links::{RefKind, Reference, find_references, reference_project, reference_url};
pub use model::*;
pub use remote::{GitLabRemote, parse_remote, project_web_url};
pub use review::{LinePair, file_patch, line_pair, position_for};
pub use suggestion::{Suggestion, apply_reviewed_suggestion, apply_suggestion, parse_suggestions};
pub use trace::{AnsiColor, TraceLine, TraceSpan, parse_trace};

/// gitlab.com, the server an account gets when none is typed.
pub const GITLAB_COM: &str = "https://gitlab.com";
