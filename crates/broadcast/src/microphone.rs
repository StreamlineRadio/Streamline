//! One microphone in the engine: what its device records, at its gain. It has two ways out. `OUT` is
//! silent until push-to-talk, and `SELF_MONITOR` is for the DJ who wants to hear it.
//!
//! Push-to-talk only moves a gain. The device records on, so the first syllable is there.

use serde::Deserialize;
use streamline_audio::graph::{GraphBuilder, NodeId as GraphNode};
use streamline_audio::input_port::InputChannels;
use streamline_audio::utility::GainHandle;
use streamline_core::routing::{Endpoint, NodeId, OUT, SELF_MONITOR};

/// What the user chose in a window, as its settings in the layout have it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MicrophoneSettings {
    /// `None` is the default device of the audio host.
    pub device_id: Option<String>,
    /// The channel of the device that is heard on both sides, or the ones for the left and the right.
    /// They count from 0.
    pub channels: Vec<u16>,
    /// The buffer of the device, from 64 to 256 frames.
    pub buffer_frames: u32,
    /// `None` is silence. It goes up to 24 dB.
    pub gain_db: Option<f32>,
    /// Whether the DJ hears it.
    pub self_monitor: bool,
    /// He hears it while it is on air, and not before.
    pub self_monitor_only_on_air: bool,
}

impl Default for MicrophoneSettings {
    fn default() -> Self {
        Self {
            device_id: None,
            channels: vec![0],
            buffer_frames: 256,
            gain_db: Some(0.0),
            self_monitor: false,
            self_monitor_only_on_air: false,
        }
    }
}

impl MicrophoneSettings {
    /// The defaults when these are no settings of a microphone.
    pub fn from_json(settings_json: &str) -> Self {
        serde_json::from_str(settings_json).unwrap_or_default()
    }

    pub(crate) fn input_channels(&self) -> InputChannels {
        match self.channels[..] {
            [] => InputChannels::mono(0),
            [channel] => InputChannels::mono(channel),
            [left, right, ..] => InputChannels { left, right },
        }
    }
}

/// Adds the node that gives what the device records.
type AddInput = Box<dyn Fn(&mut GraphBuilder) -> GraphNode + Send + Sync>;

pub(crate) struct EngineMicrophone {
    /// The window that it is of. The routing of the layout has it by this id.
    pub(crate) instance: String,
    /// The stable id of its meter, which shows it at its gain, whether it is on air or not.
    pub(crate) meter: u32,
    add_input: AddInput,
    gain: GainHandle,
    talk: GainHandle,
    self_monitor: GainHandle,
}

/// The nodes that a microphone has in a graph.
pub(crate) struct MicrophoneNodes {
    on_air: GraphNode,
    self_monitor: GraphNode,
}

impl EngineMicrophone {
    /// Nothing comes out of it yet.
    pub(crate) fn new(instance: String, meter: u32, add_input: AddInput) -> Self {
        Self {
            instance,
            meter,
            add_input,
            gain: GainHandle::default(),
            talk: GainHandle::silent(),
            self_monitor: GainHandle::silent(),
        }
    }

    pub(crate) fn set_gain_db(&self, gain_db: Option<f32>) {
        self.gain.set_gain_db(gain_db.unwrap_or(f32::NEG_INFINITY));
    }

    pub(crate) fn set_talking(&self, is_talking: bool) {
        let_through(&self.talk, is_talking);
    }

    pub(crate) fn set_self_monitor(&self, is_heard: bool) {
        let_through(&self.self_monitor, is_heard);
    }

    pub(crate) fn is_of(&self, node: &NodeId) -> bool {
        matches!(node, NodeId::Module(window) if *window == self.instance)
    }

    pub(crate) fn has_output(&self, port: &Endpoint) -> bool {
        [OUT, SELF_MONITOR].contains(&port.port.as_str()) && self.is_of(&port.node)
    }

    pub(crate) fn add_to(&self, builder: &mut GraphBuilder) -> MicrophoneNodes {
        let input = (self.add_input)(builder);
        let gain = builder.add_metered(self.meter, self.gain.node());
        builder.connect(input, gain);
        let [on_air, self_monitor] = [&self.talk, &self.self_monitor].map(|gate| {
            let gate = builder.add(gate.node());
            builder.connect(gain, gate);
            gate
        });
        MicrophoneNodes {
            on_air,
            self_monitor,
        }
    }
}

impl MicrophoneNodes {
    pub(crate) fn output(&self, port: &Endpoint) -> GraphNode {
        if port.port == SELF_MONITOR {
            self.self_monitor
        } else {
            self.on_air
        }
    }
}

/// Over a ramp of 10 ms.
fn let_through(gate: &GainHandle, is_open: bool) {
    gate.set_gain_db(if is_open { 0.0 } else { f32::NEG_INFINITY });
}
