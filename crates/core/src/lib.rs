//! organizer-core: the engine behind Drive Organizer.
//!
//! It keeps a SQLite catalog of every file in one or more *roots* (for example
//! an extracted Google Takeout folder), extracts metadata (EXIF, Takeout JSON
//! sidecars, ffprobe), finds junk and duplicates, lets you attach labels
//! (people, places, events, tags) and answers search queries such as
//! `person:mom place:beach year:2008..2010 -tag:blurry`.

pub mod cleanup;
pub mod cluster;
pub mod compress;
pub mod db;
pub mod fold;
pub mod hashing;
pub mod kind;
pub mod labels;
pub mod library;
pub mod map;
pub mod meta;
pub mod model;
pub mod phash;
pub mod query;
pub mod refile;
pub mod scan;
pub mod search;
pub mod thumbs;

pub use db::Catalog;
pub use model::*;

/// Shared cancellation flag + progress reporting for long jobs.
pub mod job {
    use serde::Serialize;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[derive(Clone, Default)]
    pub struct CancelFlag(Arc<AtomicBool>);

    impl CancelFlag {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst)
        }
        pub fn reset(&self) {
            self.0.store(false, Ordering::SeqCst)
        }
        pub fn is_cancelled(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[derive(Debug, Clone, Serialize)]
    pub struct Progress {
        pub job: String,
        pub phase: String,
        pub done: u64,
        pub total: u64,
        pub current: Option<String>,
        pub message: Option<String>,
    }

    pub type ProgressFn<'a> = &'a (dyn Fn(Progress) + Sync);
}
