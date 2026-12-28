//! Ogg Vorbis through libvorbis (the aoTuV and Lancer builds of it), built from source and linked
//! in-process.

use std::io::{self, Write};
use std::num::{NonZeroU8, NonZeroU32};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use vorbis_rs::{
    VorbisBitrateManagementStrategy, VorbisEncoder, VorbisEncoderBuilder, VorbisError,
};

use crate::convert::PcmFormat;
use crate::encoder::{Codec, CodecError};
use crate::stream_tags::StreamTags;

/// ABR: libvorbis steers towards the configured bitrate. Its VBR is four times as fast, but strays
/// up to 10% from the bitrate.
pub struct VorbisCodec {
    format: PcmFormat,
    bitrate_kbps: u32,
    /// `None` until there is audio.
    stream: Option<LogicalStream>,
    /// The tags of the stream that starts with the next audio.
    next_tags: Option<StreamTags>,
    /// One buffer a channel: libvorbis doesn't take interleaved PCM.
    planes: Vec<Vec<f32>>,
}

impl VorbisCodec {
    /// An encoder for PCM in `format`. Which bitrates libvorbis has a mode for depends on the
    /// sample rate and the channels: 32 to 500 kbps for 44.1 and 48 kHz stereo.
    pub fn new(bitrate_kbps: u32, format: PcmFormat, tags: StreamTags) -> Result<Self, CodecError> {
        // Only to have libvorbis check the settings. The stream itself starts with the audio.
        LogicalStream::start(bitrate_kbps, format, &tags)?;
        Ok(Self {
            format,
            bitrate_kbps,
            stream: None,
            next_tags: Some(tags),
            planes: vec![Vec::new(); format.channels],
        })
    }
}

impl Codec for VorbisCodec {
    fn pcm_format(&self) -> PcmFormat {
        self.format
    }

    fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    fn start_stream(&mut self, tags: StreamTags) {
        self.next_tags = Some(tags);
    }

    fn stream_headers(&self) -> Option<Arc<[u8]>> {
        self.stream
            .as_ref()
            .map(|stream| Arc::clone(&stream.headers))
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        if let Some(tags) = self.next_tags.take() {
            let next = LogicalStream::start(self.bitrate_kbps, self.format, &tags)?;
            if let Some(ended) = self.stream.replace(next) {
                ended.finish(out)?;
            }
        }
        let stream = self.stream.as_mut().expect("the first tags start one");
        for (channel, plane) in self.planes.iter_mut().enumerate() {
            plane.clear();
            plane.extend(pcm.iter().skip(channel).step_by(self.format.channels));
        }
        stream
            .encoder
            .0
            .encode_audio_block(&self.planes)
            .map_err(vorbis_error)?;
        stream.written.move_to(out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        match self.stream.take() {
            Some(stream) => stream.finish(out),
            None => Ok(()),
        }
    }
}

/// The first encoder of the process fills the tables `findex` and `findex2`, which every encoder of
/// libvorbis reads, and libvorbis has no lock for that (`_vp_psy_init` in psy.c, on SSE only).
static BUILDING: Mutex<()> = Mutex::new(());

struct LogicalStream {
    headers: Arc<[u8]>,
    encoder: SendEncoder,
    written: Written,
}

impl LogicalStream {
    /// Writes the header pages.
    fn start(bitrate_kbps: u32, format: PcmFormat, tags: &StreamTags) -> Result<Self, CodecError> {
        let refused = || {
            CodecError(format!(
                "libvorbis has no mode for {bitrate_kbps} kbps at {} Hz with {} channels",
                format.sample_rate, format.channels
            ))
        };
        let sample_rate = NonZeroU32::new(format.sample_rate).ok_or_else(refused)?;
        let channels = u8::try_from(format.channels)
            .ok()
            .and_then(NonZeroU8::new)
            .ok_or_else(refused)?;
        let average_bitrate = bitrate_kbps
            .checked_mul(1_000)
            .and_then(NonZeroU32::new)
            .ok_or_else(refused)?;
        let written = Written::default();
        let mut builder = VorbisEncoderBuilder::new(sample_rate, channels, written.clone())
            .map_err(vorbis_error)?;
        builder
            .bitrate_management_strategy(VorbisBitrateManagementStrategy::Abr { average_bitrate })
            // The least libogg puts in a page is four packets. That is at most 85 to 128 ms,
            // depending on the sample rate, and up to 256 ms at the lowest bitrates. A minimum in
            // bytes would hold up a page for seconds while it's silent.
            .minimum_page_data_size(Some(0))
            .comment_tags(tags.comments())
            .map_err(vorbis_error)?;
        let building = BUILDING.lock().unwrap_or_else(PoisonError::into_inner);
        let encoder = builder.build().map_err(|_| refused())?;
        drop(building);
        let headers = written.lock().as_slice().into();
        Ok(Self {
            headers,
            encoder: SendEncoder(encoder),
            written,
        })
    }

    fn finish(self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.encoder.0.finish().map_err(vorbis_error)?;
        self.written.move_to(out);
        Ok(())
    }
}

/// The encoder is made on the thread that starts it and used on the encoder's own.
struct SendEncoder(VorbisEncoder<Written>);

// SAFETY: what keeps `VorbisEncoder` from being `Send` are its pointers to the state of libvorbis
// and libogg. It made that state, nothing else points to it, and neither library ties it to a
// thread. What encoders share are the global tables of libvorbis. `BUILDING` guards the filling of
// `findex` and `findex2`. The others are never changed: the FFT only writes a zero over the zero in
// its `IP` tables.
#[allow(unsafe_code)]
unsafe impl Send for SendEncoder {}

/// What the encoder wrote. It keeps its sink to itself until it is finished, so this is a second
/// handle to it. Only one thread has both.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Vec<u8>>>);

impl Written {
    fn move_to(&self, out: &mut Vec<u8>) {
        out.append(&mut self.lock());
    }

    fn lock(&self) -> MutexGuard<'_, Vec<u8>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Write for Written {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.lock().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn vorbis_error(err: VorbisError) -> CodecError {
    CodecError(format!("libvorbis: {err}"))
}
