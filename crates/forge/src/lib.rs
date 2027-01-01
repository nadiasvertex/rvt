//! Data access shared by rvt and ctx: the process runner, the Azure DevOps and GitLab clients,
//! `claude -p`, and the item model.

pub mod ado;
pub mod claude;
pub mod config;
pub mod diff;
pub mod exec;
pub mod forgejo;
pub mod git;
pub mod github;
pub mod gitlab;
pub mod host;
pub mod model;
pub mod update;

pub use host::{Forge, PostTarget};
