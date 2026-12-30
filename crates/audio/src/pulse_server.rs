//! What PulseAudio says that cpal leaves out: which devices were plugged in again, and which ones
//! the app records from. The server moves a stream to another device without a word when its own
//! one goes, and an input also when the user picks another default or moves it in a mixer.

use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::io::BufReader;
use std::os::unix::net::UnixStream;

use cpal::{DeviceId, HostId};
use pulseaudio::protocol::{
    AuthParams, AuthReply, Command, CommandReply, MAX_VERSION, Prop, Props, SetClientNameReply,
    SinkInfo, SourceInfo, SourceOutputInfo, read_reply_message, write_command_message,
};
use pulseaudio::{ClientError, cookie_path_from_env, socket_path_from_env};

use crate::device::OPEN_TIMEOUT;
use crate::device_list::{DeviceList, Listing, Serials};
use crate::open_devices::PluggedDevice;

const CLIENT_NAME: &str = "streamline-devices";

/// A connection to PulseAudio, or to what stands in for it on PipeWire.
pub(crate) struct PulseServer {
    socket: BufReader<UnixStream>,
    protocol_version: u16,
    sequence: u32,
}

impl PulseServer {
    pub(crate) fn connect() -> Result<Self, ClientError> {
        let socket_path = socket_path_from_env().ok_or(ClientError::ServerUnavailable)?;
        let socket = UnixStream::connect(socket_path)?;
        socket.set_read_timeout(Some(OPEN_TIMEOUT))?;
        socket.set_write_timeout(Some(OPEN_TIMEOUT))?;
        let mut server = Self {
            socket: BufReader::new(socket),
            protocol_version: MAX_VERSION,
            sequence: 0,
        };
        let cookie = cookie_path_from_env().and_then(|path| fs::read(path).ok());
        let auth: AuthReply = server.ask(&Command::Auth(AuthParams {
            version: MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: cookie.unwrap_or_default(),
        }))?;
        server.protocol_version = auth.version.min(MAX_VERSION);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, c_string(CLIENT_NAME));
        let _: SetClientNameReply = server.ask(&Command::SetClientName(props))?;
        Ok(server)
    }

    fn ask<R: CommandReply>(&mut self, command: &Command) -> Result<R, ClientError> {
        self.sequence = self.sequence.wrapping_add(1);
        write_command_message(
            self.socket.get_mut(),
            self.sequence,
            command,
            self.protocol_version,
        )?;
        let (sequence, reply) = read_reply_message(&mut self.socket, self.protocol_version)?;
        if sequence != self.sequence {
            return Err(ClientError::UnexpectedSequenceNumber);
        }
        Ok(reply)
    }

    /// The indexes of the devices. A device gets another one every time it comes.
    pub(crate) fn serials(&mut self) -> Result<Serials, ClientError> {
        let sinks: Vec<SinkInfo> = self.ask(&Command::GetSinkInfoList)?;
        let sources: Vec<SourceInfo> = self.ask(&Command::GetSourceInfoList)?;
        Ok(serials_of(sinks, sources))
    }

    /// The devices there are, and the ones that the app records from. Without a list to show.
    pub(crate) fn listing(&mut self) -> Result<Listing, ClientError> {
        let Serials { outputs, inputs } = self.serials()?;
        let streams: Vec<SourceOutputInfo> = self.ask(&Command::GetSourceOutputInfoList)?;
        let present = outputs.into_iter().chain(inputs);
        Ok(Listing {
            host: HostId::PulseAudio,
            present: present
                .map(|(name, serial)| PluggedDevice {
                    id: DeviceId::new(HostId::PulseAudio, name),
                    serial: Some(serial),
                })
                .collect(),
            recorded: recorded_by(std::process::id(), &streams),
            devices: DeviceList::default(),
        })
    }
}

fn serials_of(sinks: Vec<SinkInfo>, sources: Vec<SourceInfo>) -> Serials {
    Serials {
        outputs: first_by_name(sinks.into_iter().map(|sink| (sink.name, sink.index))),
        inputs: first_by_name(
            sources
                .into_iter()
                .map(|source| (source.name, source.index)),
        ),
    }
}

/// Of devices with the same name the first, which is the one that cpal opens.
fn first_by_name(devices: impl Iterator<Item = (CString, u32)>) -> HashMap<String, u64> {
    let mut indexes = HashMap::new();
    for (name, index) in devices {
        indexes
            .entry(name.to_string_lossy().into_owned())
            .or_insert(index.into());
    }
    indexes
}

/// The indexes of the sources that a program records from. `None` while the server moves one of
/// its streams.
fn recorded_by(process_id: u32, streams: &[SourceOutputInfo]) -> Option<Vec<u64>> {
    let process_id = c_string(&process_id.to_string());
    streams
        .iter()
        .filter(|stream| {
            stream.props.get(Prop::ApplicationProcessId) == Some(process_id.to_bytes_with_nul())
        })
        .map(|stream| (stream.source_index != u32::MAX).then(|| stream.source_index.into()))
        .collect()
}

fn c_string(text: &str) -> CString {
    CString::new(text).expect("it has no zero byte")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(process_id: &str, source_index: u32) -> SourceOutputInfo {
        let mut props = Props::new();
        props.set(Prop::ApplicationProcessId, c_string(process_id));
        SourceOutputInfo {
            source_index,
            props,
            ..Default::default()
        }
    }

    #[test]
    fn a_device_has_the_first_index_of_its_name_among_its_own_kind() {
        let sink = |name, index| SinkInfo {
            name: c_string(name),
            index,
            ..Default::default()
        };
        let source = |name, index| SourceInfo {
            name: c_string(name),
            index,
            ..Default::default()
        };

        let serials = serials_of(
            vec![sink("both", 39)],
            vec![source("twin", 31), source("twin", 35), source("both", 57)],
        );

        let by_name = |devices: &[(&str, u64)]| {
            HashMap::from_iter(
                devices
                    .iter()
                    .map(|(name, index)| ((*name).to_owned(), *index)),
            )
        };
        assert_eq!(serials.outputs, by_name(&[("both", 39)]));
        assert_eq!(serials.inputs, by_name(&[("twin", 31), ("both", 57)]));
    }

    #[test]
    fn only_the_streams_of_the_app_count() {
        let streams = [stream("70", 3), stream("7", 5), stream("7", 8)];

        assert_eq!(recorded_by(7, &streams), Some(vec![5, 8]));
        assert_eq!(recorded_by(71, &streams), Some(Vec::new()));
    }

    #[test]
    fn a_stream_that_is_on_its_way_to_another_source_says_nothing_yet() {
        let streams = [stream("7", 5), stream("7", u32::MAX)];

        assert_eq!(recorded_by(7, &streams), None);
    }
}
