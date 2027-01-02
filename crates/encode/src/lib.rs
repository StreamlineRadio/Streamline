//! Audio encoders. Each encoder has a bounded PCM ring in, its own thread, and a bounded byte ring
//! out. Neither ring ever blocks the side that writes to it: when one is full, the oldest data is
//! dropped and counted.

mod aac;
mod byte_ring;
mod config;
mod convert;
mod encoder;
mod flac;
mod mp3;
mod mp3_frame;
mod ogg_pages;
mod opus;
mod pcm_ring;
mod recording_clock;
mod stream_tags;
mod vorbis;
mod written;

pub use aac::{AAC_CONTENT_TYPE, AacCodec, AacError, AacProgram};
pub use config::{ConfigError, ConfigField, validate_config};
pub use convert::PcmFormat;
pub use encoder::{
    ByteReader, Codec, CodecError, Dropouts, Encoder, EncoderState, EncoderStatus, INPUT_CHANNELS,
    INPUT_SAMPLE_RATE, MakeCodec, Rotation, STATUS_INTERVAL, Setbacks, StreamStarter,
};
pub use flac::{FlacCodec, FlacDepth};
pub use mp3::{BitrateMode, Mp3Codec};
pub use opus::OpusCodec;
pub use pcm_ring::PcmWriter;
pub use recording_clock::Clock;
pub use stream_tags::{MAX_TAG_CHARS, OGG_CONTENT_TYPE, StreamTags, tag_text};
pub use vorbis::VorbisCodec;
