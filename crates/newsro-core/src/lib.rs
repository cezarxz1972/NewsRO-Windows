//! NewsRO core: everything except the window. Pure Rust, compiles and tests on any OS.
//!
//! Networking (`reqwest` + rustls), RSS/HTML/JSON-LD parsing, Romanian diacritic folding,
//! clustering and ranking, Latest wire, all-time archive and exact-day search, author
//! extraction and persistence (SQLite), thumbnail downsampling and video stream resolution.

pub mod alerts;
pub mod archive;
pub mod backup;
pub mod blocks;
pub mod breaker;
pub mod briefing;
pub mod byline;
pub mod citation;
pub mod cleanup;
pub mod cluster;
pub mod custom;
pub mod diff;
pub mod dossier;
pub mod edition;
pub mod embeds;
pub mod external;
pub mod feed;
pub mod finder;
pub mod gate;
pub mod generic;
pub mod health;
pub mod folders;
pub mod maintenance;
pub mod author;
pub mod dates;
pub mod day_archive;
pub mod entities;
pub mod extract;
pub mod hygiene;
pub mod id_range;
pub mod image_identity;
pub mod images;
pub mod model;
pub mod names;
pub mod observator_authors;
pub mod online;
pub mod opml;
pub mod net;
#[cfg(any(windows, test))]
mod pac;
pub mod parse;
pub mod period;
pub mod picture;
pub mod pictures;
pub mod plan;
pub mod portable;
pub mod protv;
pub mod protv_archive;
pub mod protv_list;
pub mod protv_recovery;
pub mod qr;
pub mod quality;
pub mod quotes;
pub mod ranking;
pub mod reader;
pub mod research;
pub mod resolver;
pub mod review;
pub mod revisions;
pub mod rss;
pub mod search;
pub mod seeker;
pub mod service;
pub mod side_index;
pub mod signoff;
pub mod sitemap_cache;
pub mod stats;
pub mod stemmer;
pub mod store;
pub mod subsites;
pub mod sync;
mod sync_store;
pub mod tempdir;
pub mod text;
pub mod timeline;
mod title_reading;
pub mod titles;
#[cfg(any(windows, test))]
mod tls;
pub mod topics;
pub mod trends;
pub mod video;
pub mod wayback;
pub mod wayback_list;

pub use model::*;
