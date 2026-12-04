//! Network- and decoder-independent radio primitives shared by desktop and iOS.

mod buffer;
pub mod follow;
mod frames;
mod icy;
pub mod logo;
mod packed;
mod playlist;
mod session;
pub mod shows;
mod signature;
mod stations;
mod transport;

pub use buffer::{Chunk, Codec, LIVE_MS, MAX_AGE, MAX_BYTES, Timeshift, still_live};
pub use frames::{FrameClock, mp3_frame_at};
pub use icy::{Icy, codec_of};
pub use packed::{TIMESTAMP_OWNER, adts_at, id3};
pub use playlist::{best_variant, playlist};
pub use session::{RadioSession, RadioSpan};
pub use signature::{SAMPLE_RATE, Signature};
pub use stations::{Station, parse_directory, presets};
pub use transport::unpack_audio;
