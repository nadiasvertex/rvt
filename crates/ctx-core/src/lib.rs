//! ctx's projects and the work in them: the store, item refresh, wait conditions, search,
//! Claude summaries and review responses. Front ends such as the ctx app build on this crate and
//! give it their terminals through [`terminals::Terminals`].

pub use forge::update;

pub mod brief;
pub mod cache;
pub mod changes;
pub mod config;
pub mod inbox;
pub mod item;
pub mod live;
pub mod next;
pub mod ops;
pub mod order;
pub mod paths;
pub mod plan;
pub mod planning;
pub mod prompt;
pub mod refresh;
pub mod respond;
pub mod reviews;
pub mod search;
pub mod store;
pub mod terminals;
pub mod transcript;
pub mod wait;
pub mod watch;
