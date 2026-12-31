//! An output device for tests, without sound. It goes through cpal like a real one and calls back
//! on a thread of its own, faster than real time. It reports errors there, as ALSA does: that it
//! got no real-time priority, before the first callback, and now and then a backend error.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::platform::CustomDevice;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{
    ChannelCount, Data, DeviceDescription, DeviceDescriptionBuilder, DeviceId, Error, ErrorKind,
    FrameCount, HostId, InputCallbackInfo, OutputCallbackInfo, OutputStreamTimestamp, SampleFormat,
    StreamConfig, StreamInstant, SupportedBufferSize, SupportedStreamConfig,
    SupportedStreamConfigRange,
};

use crate::{BLOCK_FRAMES, CHANNELS, SAMPLE_RATE};

pub const DEVICE_THREAD: &str = "silent-device";
const CALLBACKS_PER_ERROR: usize = 10;

/// A device with this name.
pub fn silent_device(name: &'static str) -> cpal::Device {
    silent_device_on(HostId::Custom, name)
}

/// A device that says it is on `host`. Only on `HostId::Custom` does it ask for real-time
/// priority, and it is always refused.
pub fn silent_device_on(host: HostId, name: &'static str) -> cpal::Device {
    CustomDevice::from_device(SilentDevice { host, name }).into()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SilentDevice {
    host: HostId,
    name: &'static str,
}

impl fmt::Display for SilentDevice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name)
    }
}

impl DeviceTrait for SilentDevice {
    type SupportedInputConfigs = std::iter::Empty<SupportedStreamConfigRange>;
    type SupportedOutputConfigs = std::iter::Once<SupportedStreamConfigRange>;
    type Stream = SilentStream;

    fn description(&self) -> Result<DeviceDescription, Error> {
        Ok(DeviceDescriptionBuilder::new(self.name).build())
    }

    fn id(&self) -> Result<DeviceId, Error> {
        Ok(DeviceId::new(self.host, self.name))
    }

    fn supported_input_configs(&self) -> Result<Self::SupportedInputConfigs, Error> {
        Ok(std::iter::empty())
    }

    fn supported_output_configs(&self) -> Result<Self::SupportedOutputConfigs, Error> {
        Ok(std::iter::once(SupportedStreamConfigRange::new(
            CHANNELS as ChannelCount,
            SAMPLE_RATE,
            SAMPLE_RATE,
            SupportedBufferSize::Unknown,
            SampleFormat::F32,
        )))
    }

    fn default_input_config(&self) -> Result<SupportedStreamConfig, Error> {
        Err(ErrorKind::UnsupportedConfig.into())
    }

    fn default_output_config(&self) -> Result<SupportedStreamConfig, Error> {
        Err(ErrorKind::UnsupportedConfig.into())
    }

    fn build_input_stream_raw<D, E>(
        &self,
        _config: StreamConfig,
        _sample_format: SampleFormat,
        _data_callback: D,
        _error_callback: E,
        _timeout: Option<Duration>,
    ) -> Result<Self::Stream, Error>
    where
        D: FnMut(&Data, &InputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        Err(ErrorKind::UnsupportedConfig.into())
    }

    fn build_output_stream_raw<D, E>(
        &self,
        _config: StreamConfig,
        _sample_format: SampleFormat,
        mut data_callback: D,
        mut error_callback: E,
        _timeout: Option<Duration>,
    ) -> Result<Self::Stream, Error>
    where
        D: FnMut(&mut Data, &OutputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        let running = Arc::new(AtomicBool::new(true));
        let thread_running = Arc::clone(&running);
        let asks_for_realtime = self.host == HostId::Custom;
        let thread = thread::Builder::new()
            .name(DEVICE_THREAD.into())
            .spawn(move || {
                let mut buffer = [0.0_f32; BLOCK_FRAMES * CHANNELS];
                let info = OutputCallbackInfo::new(OutputStreamTimestamp {
                    callback: StreamInstant::ZERO,
                    playback: StreamInstant::ZERO,
                });
                if asks_for_realtime {
                    let message = "no real-time priority for a test";
                    error_callback(Error::with_message(ErrorKind::RealtimeDenied, message));
                }
                for callback in 1.. {
                    if !thread_running.load(Ordering::Relaxed) {
                        return;
                    }
                    data_callback(&mut data_of(&mut buffer), &info);
                    if callback % CALLBACKS_PER_ERROR == 0 {
                        let message = format!("error after callback {callback}");
                        error_callback(Error::with_message(ErrorKind::BackendError, message));
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            })
            .unwrap();
        Ok(SilentStream {
            running,
            thread: Some(thread),
        })
    }
}

#[allow(unsafe_code)]
fn data_of(buffer: &mut [f32]) -> Data {
    // SAFETY: the pointer and the length are those of the buffer, whose samples are f32. The
    // callback is the only one that uses the `Data`, and the buffer outlives that call.
    unsafe { Data::from_parts(buffer.as_mut_ptr().cast(), buffer.len(), SampleFormat::F32) }
}

struct SilentStream {
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StreamTrait for SilentStream {
    fn play(&self) -> Result<(), Error> {
        Ok(())
    }

    fn pause(&self) -> Result<(), Error> {
        Ok(())
    }

    fn now(&self) -> StreamInstant {
        StreamInstant::ZERO
    }

    fn buffer_size(&self) -> Result<FrameCount, Error> {
        Ok(BLOCK_FRAMES as FrameCount)
    }
}

impl Drop for SilentStream {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
