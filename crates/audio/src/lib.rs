//! Audio for BurnO: decoding audio files to CD-DA and turning CUE sheets into CD layouts.

pub mod accuraterip;
pub mod cuefile;
pub mod decode;
pub mod encode;
pub mod slice;

pub use cuefile::{CueFile, CueTrack};
pub use decode::{AudioFile, Tags};
