//! Shared platform-independent core for ytm-rs desktop and native iOS.
//!
//! Contains the SQLite local library index, Apple Music-style Smart Playlists rule engine,
//! Spotify-style DJ analysis + per-deck transition DSP, cross-device sync snapshots,
//! and a C FFI layer consumed directly by the SwiftUI iOS app.

pub mod album_list;
pub mod dj;
pub mod ffi;
pub mod handoff;
pub mod home;
pub mod library_db;
pub mod listen_later;
pub mod musicbrainz;
pub mod normalize;
pub mod nts;
pub mod queue;
pub mod radio;
pub mod recipe;
pub mod series;
pub mod smart_playlist;
pub mod suggest;
