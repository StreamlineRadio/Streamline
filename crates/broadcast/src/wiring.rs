//! What the engine plays: the players and microphones, the nodes between them and the buses, the
//! devices, and what connects them. It goes by the routing of the layout, and builds the graphs for
//! it, off the real-time threads.
//!
//! No connection comes or goes with a click. What goes is still in a first graph, in which it fades
//! out while what comes fades in. The next graph is without it.
//!
//! A Local Output is no node of the graph. What goes into it goes to the sink of its device, at its
//! volume. When several Local Outputs on one device play the same, that goes there once, at the sum
//! of their volumes. One with a delay goes there on its own, through a node for that. Without a delay
//! there is no such node.
//!
//! An encoder that hears the master has a tap on that. One that hears something else has a node of its
//! own (see `EncoderInput`), which is the end of a connection like any other. When what the user chose
//! for it isn't there it hears the master, until that is there again.
//!
//! A player can go to the window of another layout. The connections that it has go by that window then,
//! so it plays on as it is. An encoder that the user gave the deck of one layout hears the same deck in
//! the others. It looks for that deck when it starts, when the user chooses, and when another layout
//! opens, and never in between: a new or renamed deck doesn't change what is on air.
//!
//! What the DJ hears of a microphone (`SELF_MONITOR`) is there before push-to-talk, so it never gets on
//! air: not to the master and not to an encoder, whatever the routing says, also not while that changes,
//! and not out of a node that still holds it.

use std::mem;
use std::sync::Arc;
use std::time::{Duration, Instant};

use streamline_audio::buses::{Buses, MAX_NAMED_BUSES};
use streamline_audio::ducker;
use streamline_audio::encoder_input::{self, EncoderInputHandle};
use streamline_audio::fade::{FadeHandle, FadesHandle};
use streamline_audio::graph::{self, Graph, GraphBuilder};
use streamline_audio::output_delay::OutputDelayHandle;
use streamline_audio::parameter::ParameterHandle;
use streamline_audio::tap::TapHandle;
use streamline_core::routing::{
    Edge, Endpoint, HostNode, IN, NodeId, OUT, Origin, Routing, SELF_MONITOR, TargetKind,
    find_loop, leads_to,
};
use tokio::sync::watch;

use crate::audio::EnginePlayer;
use crate::microphone::{EngineMicrophone, MicrophoneNodes};
use crate::utility_nodes::UtilityControl;

/// How long what leaves gets to go silent. That takes three blocks, unless the engine stalls. Some
/// devices ask for sound less often than every 100 ms, and a stalled one gives way to the timer
/// only after the clock's watchdog.
const CLOSE_LIMIT: Duration = Duration::from_millis(300);

const MASTER: NodeId = NodeId::Host(HostNode::Master);

pub(crate) struct Wiring {
    buses: Buses,
    /// By the id that the routing has for each.
    utilities: Vec<(String, UtilityControl)>,
    players: Vec<EnginePlayer>,
    microphones: Vec<Arc<EngineMicrophone>>,
    /// The utilities that what a DJ hears of a microphone went into since they came here. A delay
    /// holds on to it for seconds, also when the microphone is gone.
    with_self_monitor: Vec<NodeId>,
    connections: Vec<Connection>,
    encoders: Vec<Encoder>,
    /// What goes into each Local Output, by its window.
    outputs: Vec<(String, Vec<Endpoint>)>,
    devices: Vec<PlayingDevice>,
    sends: Vec<Send>,
    /// The nodes that go once they are silent. No device plays them any more.
    leaving: Vec<NodeId>,
    /// Of the newest graph.
    fades: Option<FadesHandle>,
    /// What the last change asked for.
    routing: Routing,
    /// Whether that change still has to finish.
    is_changing: bool,
    /// Whether an input that isn't here may be on its way.
    inputs_may_come: bool,
    /// Whether the next change is the one to another layout.
    opens_layout: bool,
}

/// An encoder, by the id of the tap that it reads.
struct Encoder {
    tap_id: u64,
    tap: TapHandle,
    /// What the user chose.
    chosen: Endpoint,
    /// The same in the layout that is open: another window when `chosen` is a deck of another layout.
    /// It doesn't have to be there.
    wanted: Endpoint,
    /// `None` for one that hears the master.
    own_input: Option<OwnInput>,
    heard: watch::Sender<Heard>,
}

struct OwnInput {
    handle: EncoderInputHandle,
    /// Whether it goes back to the master. What it heard stays connected until that is over.
    leaves: bool,
}

/// What an encoder hears.
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    pub input: Endpoint,
    /// Whether that is the master because what the user chose isn't there.
    pub has_fallen_back: bool,
}

impl Heard {
    pub(crate) fn chosen(input: Endpoint) -> Self {
        Self {
            input,
            has_fallen_back: false,
        }
    }
}

/// An open device, and the Local Outputs that play on it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayingDevice {
    /// The number of its `OutputSink`.
    pub(crate) sink: usize,
    pub(crate) windows: Vec<PlayingWindow>,
}

/// The window of a Local Output that plays on a device.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayingWindow {
    pub(crate) id: String,
    pub(crate) volume: f32,
    pub(crate) delay: Duration,
}

/// What a device plays of one port, for one Local Output with a delay or for all of them without one.
struct Send {
    sink: usize,
    from: Endpoint,
    /// Without any it goes silent, and then it is taken out.
    windows: Vec<String>,
    gain: ParameterHandle,
    delay: Duration,
    /// It stays until a delay that goes back to zero has got there.
    delay_node: Option<DelayNode>,
}

struct DelayNode {
    handle: OutputDelayHandle,
    /// Of the connection that goes into it.
    fade: FadeHandle,
}

/// A `Send` that there has to be.
struct WantedSend<'a> {
    sink: usize,
    from: &'a Endpoint,
    windows: Vec<&'a str>,
    /// Whether the device plays the port for one of them already.
    plays: bool,
    gain: f32,
    delay: Duration,
}

/// A connection of which both ends are there.
struct Connection {
    edge: Edge,
    fade: FadeHandle,
    fades_out: bool,
}

/// A change that has to lose something first: see `Wiring::finish`.
pub(crate) struct Unfinished<'a> {
    wanted: Wanted<'a>,
    leaving_players: Vec<EnginePlayer>,
    /// Whether what comes waits until what leaves is gone.
    comes_after: bool,
    deadline: Instant,
}

/// What to play from now on.
struct Wanted<'a> {
    players: &'a [EnginePlayer],
    microphones: &'a [Arc<EngineMicrophone>],
    routing: &'a Routing,
    /// The connections that can be played, also those to the encoders. Those of a module that isn't
    /// running are silent, and so are those of a port that the engine doesn't know.
    edges: Vec<Edge>,
    /// The nodes that are here as another kind of node, or with a sound that must not go on. They
    /// leave before the new ones come.
    replaced: Vec<NodeId>,
}

impl<'a> Wanted<'a> {
    fn new(
        players: &'a [EnginePlayer],
        microphones: &'a [Arc<EngineMicrophone>],
        routing: &'a Routing,
        encoders: &[Encoder],
        replaced: Vec<NodeId>,
    ) -> Self {
        let has_output = |port: &Endpoint| {
            routing.has_output(port)
                || players.iter().any(|player| player.has_output(port))
                || microphones.iter().any(|it| it.has_output(port))
        };
        let edges = routing.edges.iter();
        let edges = edges.filter(|edge| routing.input_kind(&edge.to) == Some(edge.target_kind));
        let to_encoders = encoders.iter().filter_map(Encoder::wanted_edge);
        let edges = edges.cloned().chain(to_encoders);
        let edges: Vec<Edge> = edges.filter(|edge| has_output(&edge.from)).collect();
        let all_edges: Vec<&Edge> = edges.iter().collect();
        let is_wanted = |edge: &&Edge| !puts_self_monitor_on_air(edge, &all_edges);
        let edges = edges.iter().filter(is_wanted).cloned().collect();
        Self {
            players,
            microphones,
            routing,
            edges,
            replaced,
        }
    }

    fn has_player(&self, player: &EnginePlayer) -> bool {
        self.players.iter().any(|wanted| wanted.node == player.node)
    }

    fn has_microphone(&self, microphone: &Arc<EngineMicrophone>) -> bool {
        let mut wanted = self.microphones.iter();
        wanted.any(|wanted| Arc::ptr_eq(wanted, microphone))
    }

    fn keeps_utility(&self, id: &str) -> bool {
        self.keeps(&NodeId::Utility(id.to_owned()))
    }

    /// Whether a node of the app stays, or an encoder keeps an input of its own.
    fn keeps(&self, node: &NodeId) -> bool {
        match node {
            NodeId::Module(_) => self.edges.iter().any(|edge| edge.to.node == *node),
            NodeId::Host(_) | NodeId::Utility(_) => {
                self.routing.has_node(node) && !self.replaced.contains(node)
            }
        }
    }

    /// Whether what comes out of the node stays.
    fn keeps_output_of(&self, node: &NodeId) -> bool {
        self.keeps(node)
            || self.players.iter().any(|player| player.is_of(node))
            || self.microphones.iter().any(|it| it.is_of(node))
    }

    fn has_connection(&self, connection: &Connection) -> bool {
        let edge = &connection.edge;
        self.edges.iter().any(|it| connection.joins_as(it))
            && !self.replaced.contains(&edge.from.node)
            && !self.replaced.contains(&edge.to.node)
    }
}

impl EnginePlayer {
    fn has_output(&self, port: &Endpoint) -> bool {
        port.port == OUT && self.is_of(&port.node)
    }

    fn is_of(&self, node: &NodeId) -> bool {
        matches!(node, NodeId::Module(window) if *window == self.instance)
    }

    /// Whether the node is the same deck in another layout.
    fn was_of(&self, node: &NodeId) -> bool {
        matches!(node, NodeId::Module(window) if self.other_windows.contains(window))
    }

    fn window(&self) -> NodeId {
        NodeId::Module(self.instance.clone())
    }
}

/// Whether the sound that a microphone has before push-to-talk goes over this connection. A sidechain
/// only listens to it.
fn is_self_monitor(edge: &Edge) -> bool {
    edge.from.port == SELF_MONITOR && edge.target_kind == TargetKind::Input
}

/// Whether over this connection the sound that a microphone has before push-to-talk gets on air, with
/// these others.
fn puts_self_monitor_on_air(edge: &Edge, edges: &[&Edge]) -> bool {
    is_self_monitor(edge) && leads_to_air(&edge.to.node, edges)
}

/// Whether the sound that goes into the node gets to the master or to an encoder over these connections.
fn leads_to_air(node: &NodeId, edges: &[&Edge]) -> bool {
    let ends = edges.iter().map(|edge| &edge.to.node);
    // Nothing that a graph has a connection to is a module, except for the encoders.
    let encoders = ends.filter(|node| matches!(node, NodeId::Module(_)));
    let mut on_air = encoders.chain([&MASTER]);
    on_air.any(|target| leads_to(node, target, edges))
}

impl Encoder {
    /// The node that it is in a connection. No window has such an id.
    fn node(tap_id: u64) -> NodeId {
        NodeId::Module(format!("encoder:{tap_id}"))
    }

    /// Looks for what the user chose among these players, by the windows that they are in now.
    fn look_among(&mut self, players: &[EnginePlayer]) {
        self.wanted.clone_from(&self.chosen);
        if let Some(player) = players.iter().find(|it| it.was_of(&self.chosen.node)) {
            self.wanted.node = player.window();
        }
    }

    /// The connection for what the user chose. `None` for the master, which the encoder has a tap on.
    fn wanted_edge(&self) -> Option<Edge> {
        (self.chosen.node != MASTER).then(|| Edge {
            from: self.wanted.clone(),
            to: Endpoint::new(Self::node(self.tap_id), IN),
            origin: Origin::Auto,
            target_kind: TargetKind::Input,
        })
    }

    /// Returns the node that it has its tap on.
    fn add_to(&self, builder: &mut GraphBuilder, master: graph::NodeId) -> graph::NodeId {
        let Some(own_input) = &self.own_input else {
            return master;
        };
        let node = builder.add(if own_input.leaves {
            own_input.handle.to_master()
        } else {
            own_input.handle.to_own()
        });
        builder.connect_to_input(master, node, encoder_input::MASTER);
        node
    }

    fn tell(&self, hears_chosen: bool) {
        let heard = Heard {
            input: match hears_chosen {
                true => self.chosen.clone(),
                false => Endpoint::master(),
            },
            has_fallen_back: !hears_chosen && self.chosen.node != MASTER,
        };
        self.heard
            .send_if_modified(|before| mem::replace(before, heard.clone()) != heard);
    }
}

impl OwnInput {
    fn new(handle: EncoderInputHandle) -> Self {
        Self {
            handle,
            leaves: false,
        }
    }
}

impl DelayNode {
    /// For sound that wasn't there yet: silence for as long as the delay, and then it fades in.
    fn new(delay: Duration) -> Self {
        Self {
            handle: OutputDelayHandle::new(delay),
            fade: FadeHandle::silent(),
        }
    }

    /// For sound that plays without a delay. It goes on like that until there is enough in the node.
    fn after_no_delay(delay: Duration) -> Self {
        let handle = OutputDelayHandle::new(Duration::ZERO);
        handle.set(delay);
        Self {
            handle,
            fade: FadeHandle::full(),
        }
    }
}

impl Send {
    /// One that wasn't there yet, which fades in. Windows that play already only leave another one
    /// behind when they shared it, so that has no delay.
    fn new(wanted: &WantedSend<'_>) -> Self {
        let delay_node = (!wanted.delay.is_zero()).then(|| {
            if wanted.plays {
                DelayNode::after_no_delay(wanted.delay)
            } else {
                DelayNode::new(wanted.delay)
            }
        });
        Self {
            sink: wanted.sink,
            from: wanted.from.clone(),
            windows: wanted.owned_windows(),
            gain: ParameterHandle::fading_in(wanted.gain),
            delay: wanted.delay,
            delay_node,
        }
    }

    /// Becomes what there has to be. Returns whether that takes a new graph.
    fn go_to(&mut self, wanted: &WantedSend<'_>) -> bool {
        self.windows = wanted.owned_windows();
        self.gain.set(wanted.gain);
        self.delay = wanted.delay;
        if let Some(node) = &self.delay_node {
            node.handle.set(wanted.delay);
            return false;
        }
        if wanted.delay.is_zero() {
            return false;
        }
        self.delay_node = Some(DelayNode::after_no_delay(wanted.delay));
        true
    }

    fn go_silent(&mut self) {
        self.windows.clear();
        self.gain.set(0.0);
    }

    fn is_over(&self) -> bool {
        self.windows.is_empty() && self.gain.is_silent()
    }

    fn plays_for(&self, window: &str) -> bool {
        self.windows.iter().any(|other| other == window)
    }

    /// Takes the delay out once the sound goes through it as it is. Returns whether it did.
    fn drop_delay_that_is_over(&mut self) -> bool {
        let is_over = |node: &mut DelayNode| node.handle.is_over();
        self.delay_node.take_if(is_over).is_some()
    }
}

impl WantedSend<'_> {
    fn owned_windows(&self) -> Vec<String> {
        self.windows.iter().map(|it| (*it).to_owned()).collect()
    }
}

impl Connection {
    fn joins_as(&self, edge: &Edge) -> bool {
        self.edge.from == edge.from && self.edge.to == edge.to
    }
}

impl Wiring {
    /// The buses, with nothing on them.
    pub(crate) fn new(buses: Buses) -> Self {
        Self {
            buses,
            utilities: Vec::new(),
            players: Vec::new(),
            microphones: Vec::new(),
            with_self_monitor: Vec::new(),
            connections: Vec::new(),
            encoders: Vec::new(),
            outputs: Vec::new(),
            devices: Vec::new(),
            sends: Vec::new(),
            leaving: Vec::new(),
            fades: None,
            routing: Routing::default(),
            is_changing: false,
            inputs_may_come: false,
            opens_layout: false,
        }
    }

    /// While they may, no encoder is told that its input isn't here. The next change after that tells.
    pub(crate) fn set_inputs_may_come(&mut self, inputs_may_come: bool) {
        self.inputs_may_come = inputs_may_come;
    }

    /// The next change is the one to another layout, so every encoder looks for its deck in it.
    pub(crate) fn open_layout(&mut self) {
        self.opens_layout = true;
    }

    fn has_player(&self, player: &EnginePlayer) -> bool {
        self.players.iter().any(|kept| kept.node == player.node)
    }

    pub(crate) fn has_player_in_its_window(&self, player: &EnginePlayer) -> bool {
        let mut players = self.players.iter();
        players.any(|it| (it.node, &it.instance) == (player.node, &player.instance))
    }

    /// Plays these players and microphones and no others, each once in its list, connected as
    /// `routing` says. What stays plays on, and a player that left never plays again. `send` gets a
    /// graph for it when there has to be a new one. When something leaves, that only starts to go
    /// silent here: `finish` has to do the rest before the next change. Anything else can come in
    /// between.
    ///
    /// The routing has to be one that passes its own check, as those of the layouts do.
    pub(crate) fn change<'a>(
        &mut self,
        players: &'a [EnginePlayer],
        microphones: &'a [Arc<EngineMicrophone>],
        routing: &'a Routing,
        next_stable_id: impl Fn() -> u32,
        send: impl FnOnce(Graph),
    ) -> Option<Unfinished<'a>> {
        self.follow_windows(players);
        if mem::take(&mut self.opens_layout) {
            for encoder in &mut self.encoders {
                encoder.look_among(players);
            }
        }
        let replaced = self.set_params(routing);
        let mut wanted = Wanted::new(players, microphones, routing, &self.encoders, replaced);
        let edges: Vec<&Edge> = wanted.edges.iter().collect();
        let to_air = self.with_self_monitor.iter();
        let to_air = to_air.filter(|node| leads_to_air(node, &edges));
        wanted.replaced.extend(to_air.cloned());
        for encoder in &self.encoders {
            let hears_chosen = wanted.keeps(&Encoder::node(encoder.tap_id));
            let falls_back = !hears_chosen && encoder.chosen.node != MASTER;
            if !(falls_back && self.inputs_may_come) {
                encoder.tell(hears_chosen);
            }
        }
        self.routing.clone_from(routing);
        self.connect_outputs(routing);
        let has_to_lose = self.has_to_lose(&wanted);
        self.is_changing = has_to_lose;
        let comes_after = has_to_lose && !self.fits_next_to(&wanted);
        let mut is_added = !comes_after && self.add(&wanted, next_stable_id);
        let leaving_players = self.silence_what_leaves(&wanted);
        is_added |= self.play_outputs();
        if is_added || has_to_lose {
            send(self.graph());
        }
        has_to_lose.then(|| Unfinished {
            wanted,
            leaving_players,
            comes_after,
            deadline: Instant::now() + CLOSE_LIMIT,
        })
    }

    /// Does the rest of a change once what leaves is silent, or has had `CLOSE_LIMIT` for that. Returns
    /// false while it is too early.
    pub(crate) fn finish(
        &mut self,
        change: &Unfinished<'_>,
        next_stable_id: impl Fn() -> u32,
        send: impl FnOnce(Graph),
    ) -> bool {
        let mut players = change.leaving_players.iter();
        let has_faded = self.fades.as_ref().is_none_or(FadesHandle::are_over);
        let is_silent = has_faded && players.all(|left| left.player.is_closed());
        if !is_silent && Instant::now() < change.deadline {
            return false;
        }
        self.is_changing = false;
        if !has_faded {
            // The engine stalls. What left can still be in the monitor, which may go to the master
            // from here on.
            self.buses.empty_monitor();
        }
        self.remove_what_leaves(&change.wanted);
        if change.comes_after {
            self.add(&change.wanted, next_stable_id);
            self.play_outputs();
        }
        send(self.graph());
        true
    }

    /// Plays the Local Outputs on these devices and on no others. `send` gets a graph for it when
    /// there has to be a new one. It waits for nothing. Returns whether something is on its way to
    /// silence, or a delay to zero: the next call leaves it out, once it is there.
    pub(crate) fn set_devices(
        &mut self,
        devices: Vec<PlayingDevice>,
        send: impl FnOnce(Graph),
    ) -> bool {
        self.devices = devices;
        let count = self.sends.len();
        // Nobody hears a device that has closed.
        self.sends
            .retain(|it| self.devices.iter().any(|device| device.sink == it.sink));
        let has_closed = self.sends.len() < count;
        if self.play_outputs() || has_closed {
            send(self.graph());
        }
        let mut sends = self.sends.iter();
        sends.any(|it| it.windows.is_empty() || it.delay.is_zero() && it.delay_node.is_some())
    }

    /// Has everything here go by the windows that the players are in now.
    fn follow_windows(&mut self, players: &[EnginePlayer]) {
        let mut moved: Vec<(NodeId, NodeId)> = Vec::new();
        for player in &mut self.players {
            if let Some(now) = players.iter().find(|it| it.node == player.node) {
                let before = mem::replace(player, now.clone());
                moved.push((before.window(), now.window()));
            }
        }
        let connected = self.connections.iter_mut().map(|it| &mut it.edge.from);
        let into_outputs = self.outputs.iter_mut().flat_map(|(_, from)| from);
        let sent = self.sends.iter_mut().map(|it| &mut it.from);
        for port in connected.chain(into_outputs).chain(sent) {
            if let Some((_, now)) = moved.iter().find(|(before, _)| *before == port.node) {
                port.node.clone_from(now);
            }
        }
    }

    /// Takes what goes into the Local Outputs from the routing. One that isn't in it keeps what it
    /// had while it plays: after a switch to another layout, the devices of the old one play on until
    /// the Local Outputs of the new one have theirs.
    fn connect_outputs(&mut self, routing: &Routing) {
        let inputs = routing.module_inputs().into_iter();
        let outputs = inputs.map(|(window, from)| {
            let from: Vec<Endpoint> = from.into_iter().cloned().collect();
            (window.to_owned(), from)
        });
        let mut before = mem::replace(&mut self.outputs, outputs.collect());
        before.retain(|(window, _)| {
            let mut playing = self.devices.iter().flat_map(|device| &device.windows);
            self.outputs.iter().all(|(other, _)| other != window)
                && playing.any(|other| other.id == *window)
        });
        self.outputs.append(&mut before);
    }

    /// Has every device play what goes into its Local Outputs, from the ports that are here and stay.
    /// The rest goes silent. Returns whether there has to be a new graph for it.
    fn play_outputs(&mut self) -> bool {
        let count = self.sends.len();
        self.sends.retain(|send| !send.is_over());
        let mut has_changed = self.sends.len() < count;
        let mut wanted: Vec<WantedSend<'_>> = Vec::new();
        for device in &self.devices {
            for window in &device.windows {
                let output = self.outputs.iter().find(|(other, _)| *other == window.id);
                let from = output.into_iter().flat_map(|(_, from)| from);
                let stays = |port: &&Endpoint| !self.leaving.contains(&port.node);
                for port in from.filter(|port| self.has_output(port)).filter(stays) {
                    let plays = self.sends.iter().any(|send| {
                        (send.sink, &send.from) == (device.sink, port) && send.plays_for(&window.id)
                    });
                    let mut others = wanted.iter_mut();
                    let same = others.find(|other| {
                        (other.sink, other.from) == (device.sink, port)
                            && other.delay.is_zero()
                            && window.delay.is_zero()
                    });
                    match same {
                        Some(other) => {
                            other.windows.push(&window.id);
                            other.plays |= plays;
                            other.gain += window.volume;
                        }
                        None => wanted.push(WantedSend {
                            sink: device.sink,
                            from: port,
                            windows: vec![&window.id],
                            plays,
                            gain: window.volume,
                            delay: window.delay,
                        }),
                    }
                }
            }
        }
        let mut others: Vec<&mut Send> = self.sends.iter_mut().collect();
        // A window goes on with what it plays already. Then come the windows of another layout: they
        // go on with what the ones before them played, at the same delay if they can.
        for (is_its_own, has_same_delay) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            wanted.retain(|wanted| {
                let fits = |send: &Send| {
                    let mut windows = wanted.windows.iter();
                    (send.sink, &send.from) == (wanted.sink, wanted.from)
                        && (!is_its_own || windows.any(|window| send.plays_for(window)))
                        && if has_same_delay {
                            send.delay == wanted.delay
                        } else {
                            !send.windows.is_empty()
                        }
                };
                let fitting = (0..others.len()).filter(|index| fits(others[*index]));
                let gain = |index: &usize| others[*index].gain.target();
                let loudest = fitting.max_by(|one, other| gain(one).total_cmp(&gain(other)));
                let Some(index) = loudest else { return true };
                let send = others.swap_remove(index);
                has_changed |= send.go_to(wanted);
                false
            });
        }
        for send in others {
            send.go_silent();
        }
        let added: Vec<Send> = wanted.iter().map(Send::new).collect();
        has_changed |= !added.is_empty();
        self.sends.extend(added);
        for send in &mut self.sends {
            has_changed |= send.drop_delay_that_is_over();
        }
        has_changed
    }

    /// Whether the port is one that sound comes out of here.
    fn has_output(&self, port: &Endpoint) -> bool {
        port.port == OUT && self.has_node(&port.node)
            || self.players.iter().any(|player| player.has_output(port))
            || self.microphones.iter().any(|it| it.has_output(port))
    }

    /// Has to follow every new connection: what a DJ hears of a microphone goes on through it, from
    /// the microphone and from the nodes that have it already.
    fn remember_self_monitor(&mut self) {
        let edges: Vec<&Edge> = self.connections.iter().map(|it| &it.edge).collect();
        let from_microphones = edges.iter().filter(|edge| is_self_monitor(edge));
        let from_microphones = from_microphones.map(|edge| &edge.to.node);
        let sources: Vec<&NodeId> = from_microphones.chain(&self.with_self_monitor).collect();
        let utilities = self.utilities.iter();
        let utilities = utilities.map(|(id, _)| NodeId::Utility(id.clone()));
        self.with_self_monitor = utilities
            .filter(|node| sources.iter().any(|from| leads_to(from, node, &edges)))
            .collect();
    }

    /// Sets the nodes that stay to their new params. Returns those that are another kind of node
    /// now.
    fn set_params(&self, routing: &Routing) -> Vec<NodeId> {
        let is_replaced = |(id, control): &&(String, UtilityControl)| {
            let mut nodes = routing.nodes.iter();
            nodes.any(|node| node.id == *id && !control.set(&node.params))
        };
        let replaced = self.utilities.iter().filter(is_replaced);
        replaced
            .map(|(id, _)| NodeId::Utility(id.clone()))
            .collect()
    }

    /// Whether something here isn't wanted any more.
    fn has_to_lose(&self, wanted: &Wanted<'_>) -> bool {
        let mut buses = self.buses.named().iter();
        self.connections.iter().any(|it| !wanted.has_connection(it))
            || self.players.iter().any(|it| !wanted.has_player(it))
            || self.microphones.iter().any(|it| !wanted.has_microphone(it))
            || self
                .utilities
                .iter()
                .any(|(id, _)| !wanted.keeps_utility(id))
            || buses.any(|name| !wanted.routing.buses.contains(name))
    }

    /// Whether what comes can be in one graph with what leaves. If not, one has to wait for the
    /// other.
    fn fits_next_to(&self, wanted: &Wanted<'_>) -> bool {
        let named = self.buses.named();
        let new_buses = wanted.routing.buses.iter();
        let new_buses = new_buses.filter(|name| !named.contains(name));
        let edges = self.connections.iter().map(|connection| &connection.edge);
        let edges: Vec<&Edge> = edges.chain(&wanted.edges).collect();
        wanted.replaced.is_empty()
            && named.len() + new_buses.count() <= MAX_NAMED_BUSES
            && find_loop(edges.iter().copied()).is_none()
            && self.keeps_self_monitor_off_air(&edges)
    }

    /// Whether what the DJ hears of a microphone stays off air with these connections.
    fn keeps_self_monitor_off_air(&self, edges: &[&Edge]) -> bool {
        let mut with_self_monitor = self.with_self_monitor.iter();
        !edges.iter().any(|it| puts_self_monitor_on_air(it, edges))
            && !with_self_monitor.any(|node| leads_to_air(node, edges))
    }

    /// Adds what is wanted and isn't here yet. False when everything was.
    fn add(&mut self, wanted: &Wanted<'_>, next_stable_id: impl Fn() -> u32) -> bool {
        let mut added = false;
        for edge in &wanted.edges {
            if self.connections.iter().any(|it| it.joins_as(edge)) {
                continue;
            }
            let is_new = !self.has_node(&edge.to.node);
            if is_new && matches!(edge.to.node, NodeId::Module(_)) {
                let mut encoders = self.encoders.iter_mut();
                let encoder = encoders.find(|it| Encoder::node(it.tap_id) == edge.to.node);
                // One that stopped while the change waited has nothing to hear any more.
                let Some(encoder) = encoder else { continue };
                encoder.own_input = Some(OwnInput::new(EncoderInputHandle::from_master()));
            }
            // What comes out of a new node fades in, so what goes into it doesn't have to.
            let fade = if is_new {
                FadeHandle::full()
            } else {
                FadeHandle::silent()
            };
            self.connections.push(Connection {
                edge: edge.clone(),
                fade,
                fades_out: false,
            });
            added = true;
        }
        for name in &wanted.routing.buses {
            if !self.buses.named().contains(name) {
                let has_room = self.buses.add(name.clone());
                has_room.expect("a routing has no more buses than the engine takes");
                added = true;
            }
        }
        for node in &wanted.routing.nodes {
            if !self.utilities.iter().any(|(id, _)| *id == node.id) {
                let control = UtilityControl::new(&node.params, &next_stable_id);
                self.utilities.push((node.id.clone(), control));
                added = true;
            }
        }
        for player in wanted.players {
            if !self.has_player(player) {
                self.players.push(player.clone());
                added = true;
            }
        }
        for microphone in wanted.microphones {
            if !self
                .microphones
                .iter()
                .any(|it| Arc::ptr_eq(it, microphone))
            {
                self.microphones.push(Arc::clone(microphone));
                added = true;
            }
        }
        self.remember_self_monitor();
        added
    }

    fn has_node(&self, node: &NodeId) -> bool {
        match node {
            NodeId::Host(HostNode::Bus(name)) => self.buses.named().contains(name),
            NodeId::Host(HostNode::Master | HostNode::Monitor) => true,
            NodeId::Utility(id) => self.utilities.iter().any(|(other, _)| other == id),
            NodeId::Module(_) => {
                let mut encoders = self.encoders.iter();
                encoders.any(|it| it.own_input.is_some() && Encoder::node(it.tap_id) == *node)
            }
        }
    }

    /// Has what isn't wanted any more fade out from the next graph on. Returns the players of that.
    fn silence_what_leaves(&mut self, wanted: &Wanted<'_>) -> Vec<EnginePlayer> {
        let players = self.players.iter();
        let leaving: Vec<EnginePlayer> = players
            .filter(|player| !wanted.has_player(player))
            .cloned()
            .collect();
        for left in &leaving {
            left.player.close();
        }
        let buses = self.buses.named().iter().cloned();
        let buses = buses.map(|name| NodeId::Host(HostNode::Bus(name)));
        let utilities = self.utilities.iter();
        let utilities = utilities.map(|(id, _)| NodeId::Utility(id.clone()));
        let microphones = self.microphones.iter().map(|it| &it.instance);
        let modules = leaving.iter().map(|player| &player.instance);
        let modules = modules.chain(microphones).cloned().map(NodeId::Module);
        let nodes = buses.chain(utilities).chain(modules);
        self.leaving = nodes.filter(|node| !wanted.keeps_output_of(node)).collect();
        for connection in &mut self.connections {
            let edge = &connection.edge;
            // A player that leaves goes silent by itself. What goes into a node that leaves stays,
            // as what comes out of that node fades out.
            connection.fades_out = !wanted.has_connection(connection)
                && wanted.keeps(&edge.to.node)
                && !leaving.iter().any(|player| player.has_output(&edge.from));
        }
        for encoder in &mut self.encoders {
            if let Some(own_input) = &mut encoder.own_input {
                own_input.leaves = !wanted.keeps(&Encoder::node(encoder.tap_id));
            }
        }
        leaving
    }

    fn remove_what_leaves(&mut self, wanted: &Wanted<'_>) {
        let leaving = mem::take(&mut self.leaving);
        self.sends.retain(|it| !leaving.contains(&it.from.node));
        self.connections.retain(|it| wanted.has_connection(it));
        self.players.retain(|it| wanted.has_player(it));
        self.microphones.retain(|it| wanted.has_microphone(it));
        self.utilities.retain(|(id, _)| wanted.keeps_utility(id));
        self.with_self_monitor.retain(|node| wanted.keeps(node));
        for encoder in &mut self.encoders {
            if !wanted.keeps(&Encoder::node(encoder.tap_id)) {
                encoder.own_input = None;
            }
        }
        for name in self.buses.named().to_vec() {
            if !wanted.routing.buses.contains(&name) {
                self.buses.remove(&name);
            }
        }
    }

    /// A tap for an encoder that hears `chosen`, which is a port of a node that isn't the monitor. It
    /// waits for nothing. When that port isn't here, or something has to leave first, the encoder hears
    /// the master until the next change.
    pub(crate) fn add_tap(
        &mut self,
        tap_id: u64,
        tap: TapHandle,
        chosen: Endpoint,
    ) -> watch::Receiver<Heard> {
        let (heard, receiver) = watch::channel(Heard::chosen(Endpoint::master()));
        let mut encoder = Encoder {
            tap_id,
            tap,
            wanted: chosen.clone(),
            chosen,
            own_input: None,
            heard,
        };
        encoder.look_among(&self.players);
        if let Some(edge) = encoder.wanted_edge().filter(|edge| self.fits(edge)) {
            encoder.own_input = Some(OwnInput::new(EncoderInputHandle::from_start()));
            encoder.tell(true);
            self.connections.push(Connection {
                edge,
                fade: FadeHandle::full(),
                fades_out: false,
            });
        }
        self.encoders.push(encoder);
        receiver
    }

    /// Whether this connection to an encoder can come now.
    fn fits(&self, edge: &Edge) -> bool {
        let edges = self.connections.iter().map(|connection| &connection.edge);
        let edges: Vec<&Edge> = edges.chain([edge]).collect();
        !self.is_changing && self.has_output(&edge.from) && self.keeps_self_monitor_off_air(&edges)
    }

    pub(crate) fn remove_tap(&mut self, tap_id: u64) {
        self.encoders.retain(|encoder| encoder.tap_id != tap_id);
        let node = Encoder::node(tap_id);
        self.connections.retain(|it| it.edge.to.node != node);
    }

    /// What the encoder on this tap hears from the next change on. The same as before changes nothing.
    pub(crate) fn choose_input(&mut self, tap_id: u64, chosen: Endpoint) {
        let mut encoders = self.encoders.iter_mut();
        if let Some(encoder) = encoders.find(|it| it.tap_id == tap_id && it.chosen != chosen) {
            encoder.chosen = chosen;
            encoder.look_among(&self.players);
        }
    }

    /// What the last change asked for.
    pub(crate) fn playing(&self) -> (Vec<EnginePlayer>, Vec<Arc<EngineMicrophone>>, Routing) {
        (
            self.players.clone(),
            self.microphones.clone(),
            self.routing.clone(),
        )
    }

    /// Whether this connection is there, and stays.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn has_connection(&self, edge: &Edge) -> bool {
        let mut connections = self.connections.iter();
        connections.any(|it| it.joins_as(edge) && !it.fades_out)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn tap_ids(&self) -> Vec<u64> {
        self.encoders.iter().map(|encoder| encoder.tap_id).collect()
    }

    pub(crate) fn graph(&mut self) -> Graph {
        let mut builder = GraphBuilder::new();
        let buses = self.buses.add_to(&mut builder);
        let players: Vec<graph::NodeId> = self
            .players
            .iter()
            .map(|player| builder.add_metered(player.node, player.player.node()))
            .collect();
        let microphones: Vec<MicrophoneNodes> = self
            .microphones
            .iter()
            .map(|microphone| microphone.add_to(&mut builder))
            .collect();
        let utilities: Vec<graph::NodeId> = self
            .utilities
            .iter()
            .map(|(_, control)| control.add_to(&mut builder))
            .collect();
        let encoder_inputs: Vec<graph::NodeId> = self
            .encoders
            .iter()
            .map(|encoder| encoder.add_to(&mut builder, buses.master.output))
            .collect();
        let utility = |id: &str| {
            let index = self.utilities.iter().position(|(other, _)| other == id)?;
            Some(utilities[index])
        };
        let output = |port: &Endpoint| match &port.node {
            NodeId::Host(node) => buses.output(node),
            NodeId::Utility(id) => utility(id),
            NodeId::Module(_) => {
                let player = self.players.iter().position(|it| it.has_output(port));
                let microphone = self.microphones.iter().position(|it| it.has_output(port));
                player
                    .map(|index| players[index])
                    .or_else(|| microphone.map(|index| microphones[index].output(port)))
            }
        };
        for connection in &self.connections {
            let edge = &connection.edge;
            let from = output(&edge.from);
            let to = match &edge.to.node {
                NodeId::Host(node) => buses.input(node).map(|bus| (bus, 0)),
                NodeId::Utility(id) => utility(id).map(|node| (node, 0)),
                NodeId::Module(_) => {
                    let mut encoders = self.encoders.iter();
                    let index = encoders.position(|it| Encoder::node(it.tap_id) == edge.to.node);
                    index.map(|index| (encoder_inputs[index], encoder_input::OWN))
                }
            };
            let (from, (to, input)) = from.zip(to).expect("both ends of a connection are there");
            let edge = match edge.target_kind {
                TargetKind::Input => builder.connect_to_input(from, to, input),
                TargetKind::Sidechain => builder.connect_sidechain(from, to, ducker::SIDECHAIN),
            };
            if connection.fades_out {
                builder.fade_out(edge, &connection.fade);
            } else {
                builder.fade_in(edge, &connection.fade);
            }
        }
        for send in &self.sends {
            let mut from = output(&send.from).expect("what a device plays is there");
            if let Some(DelayNode { handle, fade }) = &send.delay_node {
                let node = builder.add(handle.node());
                let edge = builder.connect(from, node);
                builder.fade_in(edge, fade);
                from = node;
            }
            let has_limiter = matches!(
                send.from.node,
                NodeId::Host(HostNode::Master | HostNode::Monitor)
            );
            builder.send(from, send.sink, &send.gain, has_limiter);
        }
        for (encoder, node) in self.encoders.iter().zip(&encoder_inputs) {
            builder.tap(*node, &encoder.tap);
        }
        let graph = builder
            .compile(buses.master.output)
            .expect("the routing has no loop, and every tap and every node is there once");
        self.fades = Some(graph.fades());
        graph
    }
}
