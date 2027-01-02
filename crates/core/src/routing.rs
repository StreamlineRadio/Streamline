//! The routing of a layout: which sound goes where, as data. The engine builds its graph from it.
//!
//! The app makes the connections of every port that the user didn't connect by hand, again at every
//! change of the layout. A connection of a module that is off, crashed or gone stays for as long as
//! its window is in the layout, and is silent.

use std::collections::HashSet;
use std::fmt;
use std::ops::RangeInclusive;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use specta::Type;
use specta_typescript::Number;
use streamline_db::module_instances::ModuleInstance;
use streamline_db::routing as stored;
use streamline_plugin_api::{MAX_NAMED_BUSES, PortKind};

use crate::autoconnect::{self, AutomaticPort, Plugins, WaitingPort};
use crate::layouts::{DECK_MODULE_ID, LOCAL_OUTPUT_MODULE_ID, MICROPHONE_MODULE_ID};
use crate::node_ranges::{self as ranges, in_ms};
use crate::store::{FieldType, InterfaceSchema, Store};

pub use streamline_db::routing::{Origin, TargetKind};
pub use streamline_plugin_api::{BusName, HostNode};

/// The routing of the active layout in the store, with the fields of [`Routing`]. The engine plays
/// what it can of it: a connection of a module that isn't there is silent. The field `waiting` has a
/// [`WaitingPort`] for every port that isn't connected to all it asks for.
pub const INTERFACE: &str = "streamline:routing@1";
pub const INSTANCE: &str = "routing";

/// How many nodes a layout can have between the others, of all kinds together. The render thread
/// takes time for each of them in every block, and a delay takes 768 KB.
pub const MAX_UTILITY_NODES: usize = 64;

/// The ports of the nodes of the app: every one has an `OUT`, and the Ducker listens to its
/// `SIDECHAIN`.
pub const IN: &str = "in";
pub const OUT: &str = "out";
pub const SIDECHAIN: &str = "sidechain";
/// The port of a microphone on which its DJ hears it. The other one, `OUT`, is silent until
/// push-to-talk, and this one isn't. So the engine doesn't play a connection from here that gets to
/// the master, also when it was made by hand.
pub const SELF_MONITOR: &str = "monitor";

/// A port of a built-in module. The manifest of a plugin has its own.
#[derive(Debug)]
pub struct BuiltInPort {
    pub name: &'static str,
    pub kind: PortKind,
    /// What the app connects it to.
    pub(crate) connects_to: BuiltInTargets,
}

#[derive(Debug)]
pub(crate) enum BuiltInTargets {
    /// All of these.
    Hosts(&'static [HostNode]),
    /// The Local Output that the settings of its window have as [`MONITOR_OUTPUT`], or the first one
    /// when they have none. Nothing when that one isn't there.
    OneLocalOutput,
}

/// The setting of a Microphone window with the id of the Local Output window in which the DJ hears it.
pub const MONITOR_OUTPUT: &str = "monitorOutput";

/// A song on a deck is streamed and heard.
const DECK_PORTS: &[BuiltInPort] = &[BuiltInPort {
    name: OUT,
    kind: PortKind::Output,
    connects_to: BuiltInTargets::Hosts(&[HostNode::Master, HostNode::Monitor]),
}];

/// The sound of a Local Output leaves the app, so nothing comes out of it for another node.
const LOCAL_OUTPUT_PORTS: &[BuiltInPort] = &[BuiltInPort {
    name: IN,
    kind: PortKind::Input,
    connects_to: BuiltInTargets::Hosts(&[HostNode::Monitor]),
}];

/// What a microphone says on air is streamed. Its DJ hears it from the other port, and in one Local
/// Output only: every one plays the monitor of the app, and next to a loudspeaker it would howl.
const MICROPHONE_PORTS: &[BuiltInPort] = &[
    BuiltInPort {
        name: OUT,
        kind: PortKind::Output,
        connects_to: BuiltInTargets::Hosts(&[HostNode::Master]),
    },
    BuiltInPort {
        name: SELF_MONITOR,
        kind: PortKind::Output,
        connects_to: BuiltInTargets::OneLocalOutput,
    },
];

/// Empty for a module that isn't built in.
pub fn built_in_ports(module_id: &str) -> &'static [BuiltInPort] {
    match module_id {
        DECK_MODULE_ID => DECK_PORTS,
        LOCAL_OUTPUT_MODULE_ID => LOCAL_OUTPUT_PORTS,
        MICROPHONE_MODULE_ID => MICROPHONE_PORTS,
        _ => &[],
    }
}

/// Any node that a connection can go from or to. It is a text everywhere outside of Rust.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum NodeId {
    /// `host:master`, `host:monitor` or `bus:<name>`.
    Host(HostNode),
    /// `node:<id>`, of one of [`Routing::nodes`].
    Utility(String),
    /// The id of a module window, or the module id of a module without one.
    Module(String),
}

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("{0:?} is not a node of a routing")]
pub struct InvalidNodeId(String);

impl FromStr for NodeId {
    type Err = InvalidNodeId;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.split_once(':') {
            Some(("node", id)) if !id.is_empty() => Some(NodeId::Utility(id.to_owned())),
            Some(_) => text.parse().ok().map(NodeId::Host),
            None if text.is_empty() => None,
            None => Some(NodeId::Module(text.to_owned())),
        }
        .ok_or_else(|| InvalidNodeId(text.to_owned()))
    }
}

impl TryFrom<String> for NodeId {
    type Error = InvalidNodeId;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<NodeId> for String {
    fn from(node: NodeId) -> Self {
        node.to_string()
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeId::Host(node) => node.fmt(formatter),
            NodeId::Utility(id) => write!(formatter, "node:{id}"),
            NodeId::Module(id) => formatter.write_str(id),
        }
    }
}

/// A port of a node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct Endpoint {
    #[specta(type = String)]
    pub node: NodeId,
    pub port: String,
}

impl Endpoint {
    pub fn new(node: NodeId, port: impl Into<String>) -> Self {
        Endpoint {
            node,
            port: port.into(),
        }
    }

    /// What is on air.
    pub fn master() -> Self {
        Self::new(NodeId::Host(HostNode::Master), OUT)
    }
}

/// A connection, from an output to an input. What goes into one input is added up, and an output
/// can go to many.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Edge {
    pub from: Endpoint,
    pub to: Endpoint,
    pub origin: Origin,
    pub target_kind: TargetKind,
}

/// A node that the user puts between others.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct UtilityNode {
    /// A connection calls it `node:<id>`.
    pub id: String,
    #[serde(flatten)]
    pub params: UtilityParams,
}

/// What a node is, and what it is set to. A routing with a value outside its range is refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    tag = "kind",
    content = "params",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UtilityParams {
    Gain {
        /// `null` is silence, which is minus infinity: JSON has no number for it.
        #[specta(type = Option<Number>)]
        gain_db: Option<f32>,
    },
    Meter {},
    Eq {
        #[specta(type = Number)]
        low_db: f32,
        #[specta(type = Number)]
        mid_db: f32,
        #[specta(type = Number)]
        high_db: f32,
    },
    Delay {
        #[specta(type = Number)]
        time_ms: f32,
        #[specta(type = Number)]
        feedback: f32,
    },
    Ducker {
        #[specta(type = Number)]
        threshold_db: f32,
        #[specta(type = Number)]
        depth_db: f32,
        #[specta(type = Number)]
        attack_ms: f32,
        #[specta(type = Number)]
        hold_ms: f32,
        #[specta(type = Number)]
        release_ms: f32,
    },
    Agc {
        #[specta(type = Number)]
        target_db: f32,
        #[specta(type = Number)]
        attack_ms: f32,
        #[specta(type = Number)]
        release_ms: f32,
        #[specta(type = Number)]
        max_gain_db: f32,
        #[specta(type = Number)]
        gate_db: f32,
    },
}

impl UtilityNode {
    fn check(&self) -> Result<(), RoutingError> {
        let mut values = self.params.values().into_iter();
        match values.find(|(_, value, range)| !range.contains(value)) {
            Some((param, value, range)) => Err(RoutingError::OutOfRange {
                node: self.id.clone(),
                param,
                value,
                range,
            }),
            None => Ok(()),
        }
    }
}

impl UtilityParams {
    /// By their names in the JSON, with what the node takes.
    fn values(&self) -> Vec<(&'static str, f32, RangeInclusive<f32>)> {
        match *self {
            UtilityParams::Gain { gain_db: None } | UtilityParams::Meter {} => Vec::new(),
            UtilityParams::Gain {
                gain_db: Some(gain_db),
            } => vec![("gainDb", gain_db, f32::MIN..=ranges::HIGHEST_GAIN_DB)],
            UtilityParams::Eq {
                low_db,
                mid_db,
                high_db,
            } => vec![
                ("lowDb", low_db, ranges::EQ_GAIN_DB),
                ("midDb", mid_db, ranges::EQ_GAIN_DB),
                ("highDb", high_db, ranges::EQ_GAIN_DB),
            ],
            UtilityParams::Delay { time_ms, feedback } => vec![
                ("timeMs", time_ms, in_ms(ranges::DELAY_TIME)),
                ("feedback", feedback, ranges::DELAY_FEEDBACK),
            ],
            UtilityParams::Ducker {
                threshold_db,
                depth_db,
                attack_ms,
                hold_ms,
                release_ms,
            } => vec![
                ("thresholdDb", threshold_db, ranges::DUCKER_THRESHOLD_DB),
                ("depthDb", depth_db, ranges::DUCKER_DEPTH_DB),
                ("attackMs", attack_ms, in_ms(ranges::DUCKER_ATTACK)),
                ("holdMs", hold_ms, in_ms(ranges::DUCKER_HOLD)),
                ("releaseMs", release_ms, in_ms(ranges::DUCKER_RELEASE)),
            ],
            UtilityParams::Agc {
                target_db,
                attack_ms,
                release_ms,
                max_gain_db,
                gate_db,
            } => vec![
                ("targetDb", target_db, ranges::AGC_TARGET_DB),
                ("attackMs", attack_ms, in_ms(ranges::AGC_ATTACK)),
                ("releaseMs", release_ms, in_ms(ranges::AGC_RELEASE)),
                ("maxGainDb", max_gain_db, ranges::AGC_MAX_GAIN_DB),
                ("gateDb", gate_db, ranges::AGC_GATE_DB),
            ],
        }
    }
}

/// The routing of one layout. The master, the monitor and the modules aren't listed: they are there
/// anyway.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Routing {
    #[specta(type = Vec<String>)]
    pub buses: Vec<BusName>,
    pub nodes: Vec<UtilityNode>,
    pub edges: Vec<Edge>,
    /// The ports that the user connected by hand, also those with nothing on them. The app leaves
    /// them alone.
    pub manual_ports: Vec<Endpoint>,
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum RoutingError {
    #[error("the sound would go round in a loop: {}", in_order(.0))]
    Loop(Vec<NodeId>),
    #[error("there can be {MAX_NAMED_BUSES} buses at most")]
    TooManyBuses,
    #[error("there can be {MAX_UTILITY_NODES} nodes at most")]
    TooManyNodes,
    #[error("there are two nodes with the id {0:?}")]
    RepeatedNode(String),
    #[error("{param} of the node {node:?} is {value}, and has to be within {range:?}")]
    OutOfRange {
        node: String,
        param: &'static str,
        value: f32,
        range: RangeInclusive<f32>,
    },
}

fn in_order(nodes: &[NodeId]) -> String {
    let names: Vec<String> = nodes.iter().map(NodeId::to_string).collect();
    names.join(" → ")
}

impl Routing {
    /// Brings the connections in line with these windows. Those of a node that is gone go, and so
    /// do those of a port that a built-in module doesn't have. Every port of a module that the user
    /// didn't connect gets the ones that it asks for, and those ports come back. The result is the
    /// same in whatever order the windows, the nodes and the plugins came. `encoder_inputs` are the
    /// nodes that an encoder hears: the app never takes the monitor there, nor to the master.
    pub fn settle(
        &mut self,
        windows: &[ModuleInstance],
        plugins: &Plugins,
        encoder_inputs: &[NodeId],
    ) -> Vec<AutomaticPort> {
        keep_first_ones(&mut self.buses);
        keep_first_ones(&mut self.manual_ports);
        let mut edges = std::mem::take(&mut self.edges);
        edges.retain(|edge| {
            let input = match edge.target_kind {
                TargetKind::Input => PortKind::Input,
                TargetKind::Sidechain => PortKind::Sidechain,
            };
            self.has_place(&edge.from.node, windows)
                && self.has_place(&edge.to.node, windows)
                && may_have_port(&edge.from, PortKind::Output, windows)
                && may_have_port(&edge.to, input, windows)
        });
        let mut manual_ports = std::mem::take(&mut self.manual_ports);
        manual_ports.retain(|port| self.has_place(&port.node, windows));
        self.manual_ports = manual_ports;
        let (mut by_hand, by_app): (Vec<Edge>, Vec<Edge>) = edges
            .into_iter()
            .partition(|edge| edge.origin == Origin::Manual);
        let mut seen = HashSet::new();
        by_hand.retain(|edge| seen.insert((edge.from.clone(), edge.to.clone())));
        self.edges = by_hand;
        let (edges, ports) = autoconnect::connect(self, &by_app, windows, plugins, encoder_inputs);
        self.edges = edges;
        ports
    }

    /// Whether the node is in the layout, also when its module isn't running.
    fn has_place(&self, node: &NodeId, windows: &[ModuleInstance]) -> bool {
        match node {
            // A module without a window is in every layout. Only its id has a dot.
            NodeId::Module(id) => id.contains('.') || windows.iter().any(|it| it.id == *id),
            NodeId::Host(_) | NodeId::Utility(_) => self.has_node(node),
        }
    }

    /// Whether the node is one of the app that there is. The routing doesn't know the modules.
    pub fn has_node(&self, node: &NodeId) -> bool {
        match node {
            NodeId::Host(HostNode::Master | HostNode::Monitor) => true,
            NodeId::Host(HostNode::Bus(name)) => self.buses.contains(name),
            NodeId::Utility(id) => self.node(id).is_some(),
            NodeId::Module(_) => false,
        }
    }

    /// Whether the engine can play it.
    pub fn check(&self) -> Result<(), RoutingError> {
        if self.buses.len() > MAX_NAMED_BUSES {
            return Err(RoutingError::TooManyBuses);
        }
        if self.nodes.len() > MAX_UTILITY_NODES {
            return Err(RoutingError::TooManyNodes);
        }
        let mut ids = HashSet::new();
        if let Some(repeated) = self.nodes.iter().find(|node| !ids.insert(&node.id)) {
            return Err(RoutingError::RepeatedNode(repeated.id.clone()));
        }
        self.nodes.iter().try_for_each(UtilityNode::check)?;
        match find_loop(&self.edges) {
            Some(nodes) => Err(RoutingError::Loop(nodes)),
            None => Ok(()),
        }
    }

    fn node(&self, id: &str) -> Option<&UtilityNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// What a connection to this port goes into. `None` when it isn't an input of a node of the app
    /// that there is.
    pub fn input_kind(&self, port: &Endpoint) -> Option<TargetKind> {
        if !self.has_node(&port.node) {
            return None;
        }
        let is_ducker = || match &port.node {
            NodeId::Utility(id) => self
                .node(id)
                .is_some_and(|node| matches!(node.params, UtilityParams::Ducker { .. })),
            NodeId::Host(_) | NodeId::Module(_) => false,
        };
        match port.port.as_str() {
            IN => Some(TargetKind::Input),
            SIDECHAIN if is_ducker() => Some(TargetKind::Sidechain),
            _ => None,
        }
    }

    /// Whether the port is the output of a node of the app that there is.
    pub fn has_output(&self, port: &Endpoint) -> bool {
        port.port == OUT && self.has_node(&port.node)
    }

    /// What goes into the `IN` of each module: the ports that are connected to it. A Local Output of
    /// the layout is always there, also with nothing on it.
    pub fn module_inputs(&self) -> Vec<(&str, Vec<&Endpoint>)> {
        let by_hand = self.manual_ports.iter().map(|port| (port, None));
        let connected = self.edges.iter().map(|edge| (&edge.to, Some(&edge.from)));
        let mut inputs: Vec<(&str, Vec<&Endpoint>)> = Vec::new();
        for (to, from) in by_hand.chain(connected) {
            let NodeId::Module(module) = &to.node else {
                continue;
            };
            if to.port != IN {
                continue;
            }
            match inputs.iter_mut().find(|(other, _)| other == module) {
                Some((_, connected)) => connected.extend(from),
                None => inputs.push((module, from.into_iter().collect())),
            }
        }
        inputs
    }

    /// Replaces the ids of windows, for a copy of the layout.
    pub(crate) fn replace_window_ids(&mut self, new_id: impl Fn(&str) -> Option<String>) {
        let ends = self.edges.iter_mut();
        let ends = ends.flat_map(|edge| [&mut edge.from, &mut edge.to]);
        for port in ends.chain(&mut self.manual_ports) {
            if let NodeId::Module(id) = &mut port.node
                && let Some(new_id) = new_id(id)
            {
                *id = new_id;
            }
        }
    }

    pub(crate) fn rows(&self) -> stored::Routing {
        let buses = self.buses.iter().map(|name| stored::Node {
            id: HostNode::Bus(name.clone()).to_string(),
            kind: BUS_KIND.to_owned(),
            params: "{}".to_owned(),
        });
        let nodes = self.nodes.iter().map(|node| {
            let params = serde_json::to_value(&node.params).expect("the params are valid JSON");
            stored::Node {
                id: NodeId::Utility(node.id.clone()).to_string(),
                kind: params["kind"].as_str().expect("a tag is a text").to_owned(),
                params: params["params"].to_string(),
            }
        });
        stored::Routing {
            nodes: buses.chain(nodes).collect(),
            edges: self
                .edges
                .iter()
                .map(|edge| stored::Edge {
                    from: port_row(&edge.from),
                    to: port_row(&edge.to),
                    origin: edge.origin,
                    target_kind: edge.target_kind,
                })
                .collect(),
            manual_ports: self.manual_ports.iter().map(port_row).collect(),
        }
    }

    /// What this version can't read is left out, with a warning. A module that nobody would hear
    /// without it is connected again, and never gets on the stream by that. A Local Output that would
    /// go silent without it plays the monitor again.
    pub(crate) fn from_rows(rows: stored::Routing) -> Routing {
        let mut routing = Routing::default();
        for node in rows.nodes {
            match read_node(&node) {
                Some(StoredNode::Bus(name)) => routing.buses.push(name),
                Some(StoredNode::Utility(utility)) => routing.nodes.push(utility),
                None => tracing::warn!(node.id, node.kind, "a stored node can't be read"),
            }
        }
        let mut cut_off = Vec::new();
        let mut unfed = Vec::new();
        let read_end = |port, routing: &Routing| {
            read_port(port).filter(|port| {
                matches!(port.node, NodeId::Module(_)) || routing.has_node(&port.node)
            })
        };
        for edge in rows.edges.clone() {
            match (read_end(edge.from, &routing), read_end(edge.to, &routing)) {
                (Some(from), Some(to)) => routing.edges.push(Edge {
                    from,
                    to,
                    origin: edge.origin,
                    target_kind: edge.target_kind,
                }),
                (Some(from), None) => cut_off.push(from),
                (None, Some(to)) => unfed.push(to),
                (None, None) => {}
            }
        }
        let manual_ports = rows.manual_ports.into_iter();
        routing.manual_ports = manual_ports.filter_map(read_port).collect();
        unfed.retain(|port| routing.edges.iter().all(|edge| edge.to != *port));
        routing.manual_ports.retain(|port| !unfed.contains(port));
        let mut of_modules = Vec::new();
        while let Some(port) = cut_off.pop() {
            cut_off.extend(routing.cut_off_before(&port.node));
            if matches!(port.node, NodeId::Module(_)) {
                of_modules.push(port);
            }
        }
        let audible = routing.audible(rows.edges);
        for port in of_modules {
            routing.connect_again(port, &audible);
        }
        routing
    }

    /// The stored connections that let sound through: a sidechain only listens, and a gain can be
    /// silent.
    fn audible(&self, mut edges: Vec<stored::Edge>) -> Vec<stored::Edge> {
        let silent: Vec<String> = self
            .nodes
            .iter()
            .filter(|node| matches!(node.params, UtilityParams::Gain { gain_db: None }))
            .map(|node| NodeId::Utility(node.id.clone()).to_string())
            .collect();
        edges.retain(|edge| {
            edge.target_kind == TargetKind::Input && !silent.contains(&edge.from.node)
        });
        edges
    }

    /// For a port of a module that lost a connection. When it was its last one, a port that was on
    /// the stream gets what the app makes of it, and any other one gets the monitor. `audible` has
    /// the connections from before.
    fn connect_again(&mut self, port: Endpoint, audible: &[stored::Edge]) {
        if self.edges.iter().any(|edge| edge.from == port) {
            return;
        }
        if is_on_the_stream(&port, audible) {
            self.manual_ports.retain(|manual| *manual != port);
            return;
        }
        let monitor = |port| Endpoint::new(NodeId::Host(HostNode::Monitor), port);
        let to_monitor = Edge {
            from: port,
            to: monitor(IN),
            origin: Origin::Manual,
            target_kind: TargetKind::Input,
        };
        if !is_on_the_stream(&monitor(OUT), audible)
            && find_loop(self.edges.iter().chain([&to_monitor])).is_none()
        {
            self.edges.push(to_monitor);
        }
    }

    /// Takes away the connections into a bus or a utility node that has nowhere to go any more, and
    /// returns where they came from.
    fn cut_off_before(&mut self, node: &NodeId) -> Vec<Endpoint> {
        let is_heard = match node {
            NodeId::Host(HostNode::Bus(_)) | NodeId::Utility(_) => {
                self.edges.iter().any(|edge| edge.from.node == *node)
            }
            NodeId::Host(HostNode::Master | HostNode::Monitor) | NodeId::Module(_) => true,
        };
        if is_heard {
            return Vec::new();
        }
        let edges = std::mem::take(&mut self.edges).into_iter();
        let (into, others) = edges.partition(|edge| edge.to.node == *node);
        self.edges = others;
        into.into_iter().map(|edge| edge.from).collect()
    }

    /// Publishes this as the routing of the active layout, with the ports that wait for something.
    /// `register_interface` goes before it.
    pub fn publish(&self, waiting: &[WaitingPort], store: &Store) {
        let Value::Object(mut fields) = json!(self) else {
            unreachable!("a routing is a JSON object");
        };
        fields.insert("waiting".to_owned(), json!(waiting));
        let published = store.publish(INSTANCE, INTERFACE, fields);
        published.expect("the interface has the fields of Routing");
    }
}

pub fn register_interface(store: &Store) {
    store.register_interface(
        INTERFACE,
        InterfaceSchema::new()
            .field("buses", FieldType::Json)
            .field("nodes", FieldType::Json)
            .field("edges", FieldType::Json)
            .field("manualPorts", FieldType::Json)
            .field("waiting", FieldType::Json),
    );
}

const BUS_KIND: &str = "bus";

enum StoredNode {
    Bus(BusName),
    Utility(UtilityNode),
}

fn read_node(row: &stored::Node) -> Option<StoredNode> {
    match row.id.parse().ok()? {
        NodeId::Host(HostNode::Bus(name)) if row.kind == BUS_KIND => Some(StoredNode::Bus(name)),
        NodeId::Utility(id) => {
            let params: Value = serde_json::from_str(&row.params).ok()?;
            let params =
                serde_json::from_value(json!({"kind": row.kind, "params": params})).ok()?;
            let node = UtilityNode { id, params };
            node.check().ok()?;
            Some(StoredNode::Utility(node))
        }
        _ => None,
    }
}

/// Whether what comes out of the port gets to the master.
fn is_on_the_stream(port: &Endpoint, audible: &[stored::Edge]) -> bool {
    let port = port_row(port);
    let connected = audible.iter().filter(|edge| edge.from == port);
    let connected = connected.map(|edge| &edge.to.node).collect();
    comes_after(connected, &HostNode::Master.to_string(), |node| {
        let from_here = audible.iter().filter(|edge| edge.from.node == *node);
        from_here.map(|edge| &edge.to.node).collect()
    })
}

/// Whether the sound that goes into the node gets to `target` over these connections. A sidechain only
/// listens.
pub fn leads_to(node: &NodeId, target: &NodeId, edges: &[&Edge]) -> bool {
    comes_after(vec![node], target, |node| {
        let from_here = edges.iter().filter(|edge| edge.from.node == *node);
        let audible = from_here.filter(|edge| edge.target_kind == TargetKind::Input);
        audible.map(|edge| &edge.to.node).collect()
    })
}

/// Whether `target` is one of these nodes, or comes after one of them.
pub(crate) fn comes_after<'a, T: Eq + std::hash::Hash>(
    mut nodes: Vec<&'a T>,
    target: &T,
    after: impl Fn(&T) -> Vec<&'a T>,
) -> bool {
    let mut seen = HashSet::new();
    while let Some(node) = nodes.pop() {
        if node == target {
            return true;
        }
        if seen.insert(node) {
            nodes.extend(after(node));
        }
    }
    false
}

/// As the database has it.
pub fn port_row(port: &Endpoint) -> stored::Port {
    stored::Port {
        node: port.node.to_string(),
        port: port.port.clone(),
    }
}

/// `None` for a node that can't be read.
pub fn read_port(row: stored::Port) -> Option<Endpoint> {
    match row.node.parse() {
        Ok(node) => Some(Endpoint::new(node, row.port)),
        Err(err) => {
            tracing::warn!(%err, "a stored port can't be read");
            None
        }
    }
}

/// False for a port that the module doesn't have. Only the ports of the built-in modules are known
/// here.
fn may_have_port(port: &Endpoint, kind: PortKind, windows: &[ModuleInstance]) -> bool {
    let is_node = |window: &&ModuleInstance| NodeId::Module(window.id.clone()) == port.node;
    let window = windows.iter().find(is_node);
    let ports = window.map_or(&[][..], |window| built_in_ports(&window.module_id));
    let is_port = |own: &BuiltInPort| own.name == port.port && own.kind == kind;
    ports.is_empty() || ports.iter().any(is_port)
}

fn keep_first_ones<T: Clone + Eq + std::hash::Hash>(items: &mut Vec<T>) {
    let mut seen = HashSet::new();
    items.retain(|item| seen.insert(item.clone()));
}

/// The nodes of a loop in these connections, in the order the sound goes through them. Everything
/// that goes into a node counts as coming out of it again: a sidechain too, and all that goes into
/// a module.
pub fn find_loop<'a>(edges: impl IntoIterator<Item = &'a Edge>) -> Option<Vec<NodeId>> {
    let mut edges: Vec<(&NodeId, &NodeId)> = edges
        .into_iter()
        .map(|edge| (&edge.from.node, &edge.to.node))
        .collect();
    // An edge from a node that nothing goes into is in no loop. Without those, what is left has a
    // way back from every node.
    loop {
        let count = edges.len();
        let targets: HashSet<&NodeId> = edges.iter().map(|(_, to)| *to).collect();
        edges.retain(|(from, _)| targets.contains(from));
        if edges.len() == count {
            break;
        }
    }
    let mut way_back = vec![edges.first()?.0];
    loop {
        let node = way_back[way_back.len() - 1];
        let (before, _) = edges.iter().find(|(_, to)| *to == node)?;
        if let Some(start) = way_back.iter().position(|passed| passed == before) {
            return Some(
                way_back[start..]
                    .iter()
                    .rev()
                    .map(|it| (*it).clone())
                    .collect(),
            );
        }
        way_back.push(before);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autoconnect::{WaitingReason, WaitingTarget};
    use crate::layouts::{LIBRARY_MODULE_ID, LOCAL_OUTPUT_MODULE_ID};
    use crate::store::{QUEUE_CAPACITY, StoreMessage};

    fn window(id: &str, module_id: &str) -> ModuleInstance {
        ModuleInstance {
            id: id.to_owned(),
            module_id: module_id.to_owned(),
            title: String::new(),
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
            z_index: 1,
            minimized: false,
            settings_json: "{}".to_owned(),
        }
    }

    fn port(text: &str) -> Endpoint {
        let (node, port) = text.split_once('#').unwrap_or((text, OUT));
        Endpoint::new(node.parse().unwrap(), port)
    }

    /// `to` has its port after a `#`, or it is `in`.
    fn edge(from: &str, to: &str, origin: Origin) -> Edge {
        let to = if to.contains('#') {
            port(to)
        } else {
            port(&format!("{to}#in"))
        };
        Edge {
            target_kind: match to.port.as_str() {
                SIDECHAIN => TargetKind::Sidechain,
                _ => TargetKind::Input,
            },
            from: port(from),
            to,
            origin,
        }
    }

    fn auto(from: &str, to: &str) -> Edge {
        edge(from, to, Origin::Auto)
    }

    fn manual(from: &str, to: &str) -> Edge {
        edge(from, to, Origin::Manual)
    }

    fn gain(id: &str) -> UtilityNode {
        UtilityNode {
            id: id.to_owned(),
            params: UtilityParams::Gain { gain_db: Some(0.0) },
        }
    }

    fn ducker(id: &str) -> UtilityNode {
        UtilityNode {
            id: id.to_owned(),
            params: UtilityParams::Ducker {
                threshold_db: -40.0,
                depth_db: -12.0,
                attack_ms: 10.0,
                hold_ms: 300.0,
                release_ms: 500.0,
            },
        }
    }

    fn settled(mut routing: Routing, windows: &[ModuleInstance]) -> Routing {
        routing.settle(windows, &Plugins::default(), &[]);
        routing
    }

    fn sorted(routing: &Routing) -> Vec<String> {
        let mut edges: Vec<String> = routing
            .edges
            .iter()
            .map(|edge| format!("{edge:?}"))
            .collect();
        edges.sort();
        edges
    }

    #[test]
    fn every_deck_goes_to_the_master_and_the_monitor_and_nothing_else_is_connected() {
        let windows = [
            window("library", LIBRARY_MODULE_ID),
            window("a", DECK_MODULE_ID),
            window("b", DECK_MODULE_ID),
            window("mixer", "com.alice.mixer"),
        ];

        let routing = settled(Routing::default(), &windows);

        assert_eq!(
            routing.edges,
            [
                auto("a", "host:master"),
                auto("a", "host:monitor"),
                auto("b", "host:master"),
                auto("b", "host:monitor"),
            ]
        );
        assert_eq!(routing.manual_ports, []);
        assert_eq!(settled(routing.clone(), &windows), routing);
    }

    #[test]
    fn the_order_in_which_the_windows_came_changes_no_connection() {
        let a = window("a", DECK_MODULE_ID);
        let b = window("b", DECK_MODULE_ID);

        let both_at_once = settled(Routing::default(), &[a.clone(), b.clone()]);
        let mut one_by_one = settled(Routing::default(), std::slice::from_ref(&b));
        one_by_one.settle(&[b, a], &Plugins::default(), &[]);

        assert_eq!(sorted(&one_by_one), sorted(&both_at_once));
    }

    #[test]
    fn a_port_that_the_user_connected_stays_as_it_is_also_with_nothing_on_it() {
        let windows = [
            window("a", DECK_MODULE_ID),
            window("b", DECK_MODULE_ID),
            window("c", DECK_MODULE_ID),
        ];
        let routing = Routing {
            buses: vec!["cue".parse().unwrap()],
            edges: vec![manual("a", "bus:cue"), auto("a", "host:master")],
            manual_ports: vec![port("a"), port("b")],
            ..Routing::default()
        };

        let routing = settled(routing, &windows);

        assert_eq!(
            routing.edges,
            [
                manual("a", "bus:cue"),
                auto("c", "host:master"),
                auto("c", "host:monitor"),
            ]
        );
        assert_eq!(routing.manual_ports, [port("a"), port("b")]);
    }

    #[test]
    fn every_local_output_plays_the_monitor_until_the_user_connects_it() {
        let windows = [
            window("phones", LOCAL_OUTPUT_MODULE_ID),
            window("a", DECK_MODULE_ID),
            window("booth", LOCAL_OUTPUT_MODULE_ID),
            window("off", LOCAL_OUTPUT_MODULE_ID),
        ];
        let routing = Routing {
            buses: vec!["cue".parse().unwrap()],
            edges: vec![manual("bus:cue", "phones"), manual("a", "phones")],
            manual_ports: vec![port("phones#in"), port("off#in")],
            ..Routing::default()
        };

        let routing = settled(routing, &windows);

        assert_eq!(
            routing.edges,
            [
                manual("bus:cue", "phones"),
                manual("a", "phones"),
                auto("a", "host:master"),
                auto("a", "host:monitor"),
                auto("host:monitor", "booth"),
            ]
        );
        assert_eq!(settled(routing.clone(), &windows), routing);
        assert_eq!(routing.check(), Ok(()));
        let mut inputs = routing.module_inputs();
        inputs.sort_by_key(|(module, _)| *module);
        assert_eq!(
            inputs,
            [
                ("booth", vec![&port("host:monitor")]),
                ("off", vec![]),
                ("phones", vec![&port("bus:cue"), &port("a")]),
            ]
        );
    }

    #[test]
    fn a_microphone_goes_to_the_master_and_what_its_dj_hears_only_to_one_local_output() {
        let picks = |output: &str| ModuleInstance {
            settings_json: json!({"selfMonitor": true, "monitorOutput": output}).to_string(),
            ..window("mic", MICROPHONE_MODULE_ID)
        };
        let nobody_picked = window("mic", MICROPHONE_MODULE_ID);
        let [booth, phones] = ["booth", "phones"].map(|id| window(id, LOCAL_OUTPUT_MODULE_ID));
        let heard_in = |windows: &[ModuleInstance]| {
            let routing = settled(Routing::default(), windows);
            assert_eq!(settled(routing.clone(), windows), routing);
            let of_microphone = routing.edges.into_iter();
            let (on_air, to_dj): (Vec<_>, Vec<_>) = of_microphone
                .filter(|edge| edge.from.node == port("mic").node)
                .partition(|edge| edge.from.port == OUT);
            assert_eq!(on_air, [auto("mic", "host:master")]);
            let to_dj = to_dj.into_iter();
            to_dj
                .map(|edge| {
                    assert_eq!(edge.from, port("mic#monitor"));
                    edge.to.node.to_string()
                })
                .collect::<Vec<_>>()
        };

        let both = |microphone| [booth.clone(), microphone, phones.clone()];
        assert_eq!(heard_in(&both(nobody_picked.clone())), ["booth"]);
        assert_eq!(heard_in(&both(picks("phones"))), ["phones"]);
        assert_eq!(heard_in(&both(picks("booth"))), ["booth"]);
        // The first one is gone. Nobody picked it, so the next one is the first now.
        assert_eq!(
            heard_in(&[nobody_picked.clone(), phones.clone()]),
            ["phones"]
        );
        // It may be a loudspeaker that is left, next to an open microphone.
        assert_eq!(heard_in(&[picks("phones"), booth.clone()]), [""; 0]);
        assert_eq!(heard_in(&[nobody_picked]), [""; 0]);
    }

    #[test]
    fn sound_gets_to_the_master_over_any_way_but_a_sidechain() {
        let edges = [
            manual("mic#monitor", "node:gain"),
            manual("node:gain", "bus:voice"),
            manual("bus:voice", "host:monitor"),
            manual("bus:voice", "node:gain"),
            manual("node:meter", "node:ducker#sidechain"),
            manual("node:ducker", "host:master"),
            manual("host:monitor", "host:master"),
        ];
        let edges: Vec<&Edge> = edges.iter().collect();
        let master = NodeId::Host(HostNode::Master);

        for node in ["node:gain", "bus:voice", "host:monitor", "host:master"] {
            assert!(leads_to(&port(node).node, &master, &edges), "{node}");
        }
        for node in ["node:meter", "bus:other"] {
            assert!(!leads_to(&port(node).node, &master, &edges), "{node}");
        }
        let without_the_last = &edges[..edges.len() - 1];
        assert!(!leads_to(
            &port("node:gain").node,
            &master,
            without_the_last
        ));
    }

    #[test]
    fn what_the_dj_hears_of_a_microphone_never_gets_on_the_stream_when_a_node_is_lost() {
        let mut rows = Routing {
            nodes: vec![gain("lost")],
            edges: vec![
                manual("mic#monitor", "node:lost"),
                manual("node:lost", "host:master"),
                manual("off#monitor", "node:lost"),
                manual("off", "host:monitor"),
            ],
            manual_ports: ["mic#monitor", "off#monitor", "off"].map(port).to_vec(),
            ..Routing::default()
        }
        .rows();
        rows.nodes[0].kind = "reverb".to_owned();
        let windows = ["mic", "off"].map(|id| window(id, MICROPHONE_MODULE_ID));

        let routing = settled(Routing::from_rows(rows), &windows);

        assert_eq!(
            routing.edges,
            [manual("off", "host:monitor"), auto("mic", "host:master"),]
        );
    }

    #[test]
    fn nothing_comes_out_of_a_local_output_and_nothing_goes_into_a_deck() {
        let windows = [
            window("a", DECK_MODULE_ID),
            window("phones", LOCAL_OUTPUT_MODULE_ID),
            window("mixer", "com.alice.mixer"),
        ];
        let listens = Edge {
            target_kind: TargetKind::Sidechain,
            ..manual("a", "phones")
        };
        let routing = Routing {
            edges: vec![
                manual("phones", "host:master"),
                manual("phones#in", "host:master"),
                manual("phones", "phones"),
                manual("host:monitor", "a"),
                manual("host:monitor", "a#out"),
                manual("a", "phones#phones"),
                listens,
                manual("mixer#voice", "phones"),
            ],
            manual_ports: vec![port("a"), port("phones#in")],
            ..Routing::default()
        };

        let routing = settled(routing, &windows);

        assert_eq!(routing.edges, [manual("mixer#voice", "phones")]);
    }

    #[test]
    fn a_local_output_plays_the_monitor_again_when_all_that_went_into_it_is_lost() {
        let load = |stored: &[(&str, &str)]| {
            let mut rows = Routing {
                nodes: vec![gain("x"), gain("lost")],
                edges: stored.iter().map(|(from, to)| manual(from, to)).collect(),
                manual_ports: vec![port("phones#in")],
                ..Routing::default()
            }
            .rows();
            rows.nodes[1].kind = "reverb".to_owned();
            for edge in &mut rows.edges {
                edge.from.node = edge.from.node.replace("node:odd", "tape:1");
            }
            settled(
                Routing::from_rows(rows),
                &[window("phones", LOCAL_OUTPUT_MODULE_ID)],
            )
        };
        let the_monitor = [auto("host:monitor", "phones")];

        let lost = load(&[("node:lost", "phones")]);
        assert_eq!(lost.edges, the_monitor);
        assert_eq!(lost.manual_ports, []);

        let not_a_node = load(&[("node:odd", "phones"), ("node:lost", "phones")]);
        assert_eq!(not_a_node.edges, the_monitor);

        let partly = load(&[("node:lost", "phones"), ("node:x", "phones")]);
        assert_eq!(partly.edges, [manual("node:x", "phones")]);
        assert_eq!(partly.manual_ports, [port("phones#in")]);

        let silent = load(&[]);
        assert_eq!(silent.edges, []);
        assert_eq!(silent.manual_ports, [port("phones#in")]);
    }

    #[test]
    fn what_was_connected_to_a_node_that_is_gone_goes_with_it() {
        let windows = [window("a", DECK_MODULE_ID)];
        let mut routing = Routing {
            buses: vec!["cue".parse().unwrap()],
            nodes: vec![gain("quiet")],
            edges: vec![
                manual("a", "node:quiet"),
                manual("node:quiet", "bus:cue"),
                manual("bus:cue", "host:monitor"),
                manual("closed", "host:master"),
            ],
            manual_ports: vec![port("a"), port("closed"), port("node:quiet")],
        };

        routing.settle(&windows, &Plugins::default(), &[]);
        assert_eq!(
            routing.edges,
            [
                manual("a", "node:quiet"),
                manual("node:quiet", "bus:cue"),
                manual("bus:cue", "host:monitor"),
            ]
        );
        assert_eq!(routing.manual_ports, [port("a"), port("node:quiet")]);

        routing.nodes.clear();
        routing.settle(&windows, &Plugins::default(), &[]);
        assert_eq!(routing.edges, [manual("bus:cue", "host:monitor")]);
        assert_eq!(routing.manual_ports, [port("a")]);

        routing.buses.clear();
        routing.settle(&[], &Plugins::default(), &[]);
        assert_eq!(routing, Routing::default());
    }

    #[test]
    fn the_connections_of_a_module_stay_while_its_window_does_and_those_without_a_window_always() {
        let edges = vec![
            manual("com.alice.mic", "host:master"),
            manual("mixer", "host:monitor"),
        ];
        let mut routing = Routing {
            edges: edges.clone(),
            ..Routing::default()
        };

        routing.settle(
            &[window("mixer", "com.alice.mixer")],
            &Plugins::default(),
            &[],
        );
        assert_eq!(routing.edges, edges);

        routing.settle(&[], &Plugins::default(), &[]);
        assert_eq!(routing.edges, edges[..1]);
    }

    #[test]
    fn a_connection_or_bus_that_is_there_twice_counts_once() {
        let routing = Routing {
            buses: vec!["cue".parse().unwrap(), "cue".parse().unwrap()],
            edges: vec![
                manual("com.alice.mic", "bus:cue"),
                manual("com.alice.mic", "bus:cue"),
                manual("a", "host:master"),
            ],
            manual_ports: vec![port("com.alice.mic"), port("com.alice.mic")],
            ..Routing::default()
        };

        let routing = settled(routing, &[window("a", DECK_MODULE_ID)]);

        assert_eq!(routing.buses.len(), 1);
        assert_eq!(routing.manual_ports.len(), 1);
        assert_eq!(
            routing.edges,
            [
                manual("com.alice.mic", "bus:cue"),
                manual("a", "host:master"),
                auto("a", "host:monitor"),
            ]
        );
    }

    fn with_edges(edges: &[(&str, &str)]) -> Routing {
        Routing {
            nodes: vec![gain("a"), gain("b"), ducker("duck")],
            edges: edges.iter().map(|(from, to)| manual(from, to)).collect(),
            ..Routing::default()
        }
    }

    #[track_caller]
    fn assert_loop(edges: &[(&str, &str)], nodes: &[&str]) {
        let refused = with_edges(edges).check().unwrap_err();
        let RoutingError::Loop(found) = &refused else {
            panic!("{refused}");
        };
        let found: Vec<String> = found.iter().map(NodeId::to_string).collect();
        let start = found.iter().position(|node| node == nodes[0]).unwrap();
        let turned: Vec<_> = found[start..].iter().chain(&found[..start]).collect();
        assert_eq!(turned, nodes);
    }

    #[test]
    fn a_routing_without_a_loop_is_fine_also_when_two_ways_come_together() {
        let edges = [
            ("deck", "node:a"),
            ("deck", "node:b"),
            ("node:a", "node:duck"),
            ("node:b", "node:duck#sidechain"),
            ("deck", "host:master"),
            ("node:duck", "host:master"),
            ("host:master", "host:monitor"),
        ];

        assert_eq!(with_edges(&edges).check(), Ok(()));
        assert_eq!(Routing::default().check(), Ok(()));
    }

    #[test]
    fn a_loop_is_refused_with_the_nodes_that_are_in_it() {
        assert_loop(&[("node:a", "node:a")], &["node:a"]);
        assert_loop(
            &[
                ("deck", "node:a"),
                ("node:a", "node:b"),
                ("node:b", "node:a"),
                ("node:b", "host:master"),
            ],
            &["node:a", "node:b"],
        );
        assert_loop(
            &[
                ("host:master", "node:a"),
                ("node:a", "host:monitor"),
                ("host:monitor", "host:master"),
            ],
            &["host:master", "node:a", "host:monitor"],
        );

        let refused = with_edges(&[("node:a", "node:b"), ("node:b", "node:a")]).check();
        let message = refused.unwrap_err().to_string();
        assert!(
            message.starts_with("the sound would go round in a loop: node:"),
            "{message}"
        );
    }

    #[test]
    fn a_loop_through_a_sidechain_is_one_too() {
        assert_loop(
            &[
                ("deck", "node:duck"),
                ("node:duck", "node:a"),
                ("node:a", "node:duck#sidechain"),
            ],
            &["node:duck", "node:a"],
        );
    }

    #[test]
    fn what_goes_into_a_module_comes_out_of_all_its_ports_again() {
        assert_loop(
            &[
                ("mixer#phones", "node:a"),
                ("node:a", "mixer#voice"),
                ("mixer#out", "host:master"),
            ],
            &["mixer", "node:a"],
        );
    }

    #[test]
    fn more_buses_than_the_engine_takes_and_two_nodes_with_one_id_are_refused() {
        let buses = |count: usize| Routing {
            buses: (1..=count)
                .map(|number| format!("bus-{number}").parse().unwrap())
                .collect(),
            ..Routing::default()
        };
        assert_eq!(buses(MAX_NAMED_BUSES).check(), Ok(()));
        assert_eq!(
            buses(MAX_NAMED_BUSES + 1).check(),
            Err(RoutingError::TooManyBuses)
        );

        let twice = Routing {
            nodes: vec![gain("a"), ducker("a")],
            ..Routing::default()
        };
        assert_eq!(
            twice.check(),
            Err(RoutingError::RepeatedNode("a".to_owned()))
        );
    }

    #[test]
    fn only_a_ducker_has_a_sidechain_and_only_a_node_that_is_there_has_ports() {
        let routing = Routing {
            buses: vec!["cue".parse().unwrap()],
            ..with_edges(&[])
        };

        for (text, kind) in [
            ("host:master#in", Some(TargetKind::Input)),
            ("host:monitor#in", Some(TargetKind::Input)),
            ("bus:cue#in", Some(TargetKind::Input)),
            ("node:a#in", Some(TargetKind::Input)),
            ("node:duck#in", Some(TargetKind::Input)),
            ("node:duck#sidechain", Some(TargetKind::Sidechain)),
            ("node:a#sidechain", None),
            ("host:master#sidechain", None),
            ("host:master#out", None),
            ("bus:other#in", None),
            ("node:other#in", None),
            ("mixer#in", None),
        ] {
            assert_eq!(routing.input_kind(&port(text)), kind, "{text}");
        }
        for text in ["host:master", "host:monitor", "bus:cue", "node:duck"] {
            assert!(routing.has_output(&port(text)), "{text}");
        }
        for text in ["node:other", "bus:other", "mixer", "host:master#in"] {
            assert!(!routing.has_output(&port(text)), "{text}");
        }
    }

    #[test]
    fn a_node_is_a_text_in_json_and_what_is_not_one_is_refused() {
        for text in [
            "host:master",
            "bus:cue",
            "node:7f",
            "2f1c-window",
            "com.alice.mic",
        ] {
            assert_eq!(text.parse::<NodeId>().unwrap().to_string(), text);
        }
        for text in ["", "node:", "host:out", "bus:Cue", "window:2"] {
            let refused = text.parse::<NodeId>().unwrap_err();
            assert_eq!(refused, InvalidNodeId(text.to_owned()));
        }
    }

    fn full_routing() -> Routing {
        let node = |id: &str, params| UtilityNode {
            id: id.to_owned(),
            params,
        };
        Routing {
            buses: vec!["cue".parse().unwrap()],
            nodes: vec![
                node("silent", UtilityParams::Gain { gain_db: None }),
                node("meter", UtilityParams::Meter {}),
                node(
                    "eq",
                    UtilityParams::Eq {
                        low_db: -6.0,
                        mid_db: 0.0,
                        high_db: 1.5,
                    },
                ),
                node(
                    "delay",
                    UtilityParams::Delay {
                        time_ms: 250.0,
                        feedback: 0.25,
                    },
                ),
                ducker("duck"),
                node(
                    "agc",
                    UtilityParams::Agc {
                        target_db: -18.0,
                        attack_ms: 1000.0,
                        release_ms: 3000.0,
                        max_gain_db: 12.0,
                        gate_db: -45.0,
                    },
                ),
            ],
            edges: vec![
                auto("a", "node:silent"),
                manual("com.alice.mic#voice", "node:duck#sidechain"),
            ],
            manual_ports: vec![port("com.alice.mic#voice")],
        }
    }

    #[test]
    fn a_routing_is_the_same_after_a_trip_through_the_database_or_an_export() {
        let routing = full_routing();

        assert_eq!(Routing::from_rows(routing.rows()), routing);
        let exported = serde_json::to_string(&routing).unwrap();
        assert_eq!(serde_json::from_str::<Routing>(&exported).unwrap(), routing);
        let json: Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(
            json["nodes"][0],
            json!({"id": "silent", "kind": "gain", "params": {"gainDb": null}})
        );
        assert_eq!(
            json["edges"][1],
            json!({
                "from": {"node": "com.alice.mic", "port": "voice"},
                "to": {"node": "node:duck", "port": "sidechain"},
                "origin": "manual",
                "targetKind": "sidechain",
            })
        );
        let rows = routing.rows();
        assert_eq!(
            (rows.nodes[0].id.as_str(), rows.nodes[0].kind.as_str()),
            ("bus:cue", "bus")
        );
        assert_eq!(
            (rows.nodes[1].id.as_str(), rows.nodes[1].kind.as_str()),
            ("node:silent", "gain")
        );
        assert_eq!(rows.nodes[1].params, r#"{"gainDb":null}"#);
    }

    #[test]
    fn a_stored_node_or_connection_that_can_not_be_read_is_left_out() {
        let mut rows = full_routing().rows();
        for (id, kind, params) in [
            ("bus:Cue", "bus", "{}"),
            ("bus:other", "gain", "{}"),
            ("node:reverb", "reverb", "{}"),
            ("node:broken", "gain", "{"),
            ("deck", "gain", r#"{"gainDb":0}"#),
        ] {
            rows.nodes.push(stored::Node {
                id: id.to_owned(),
                kind: kind.to_owned(),
                params: params.to_owned(),
            });
        }
        let mut edge = rows.edges[0].clone();
        edge.to.node = "host:nowhere".to_owned();
        rows.edges.push(edge.clone());
        rows.manual_ports.push(edge.to);

        assert_eq!(Routing::from_rows(rows), full_routing());
    }

    /// A deck by hand through two nodes to the master, as rows.
    fn deck_through(first: UtilityNode, second: UtilityNode) -> stored::Routing {
        let [to_first, to_second] = [&first, &second].map(|node| format!("node:{}", node.id));
        let routing = Routing {
            edges: vec![
                manual("a", &to_first),
                manual(&to_first, &to_second),
                manual(&to_second, "host:master"),
            ],
            nodes: vec![first, second],
            manual_ports: vec![port("a")],
            ..Routing::default()
        };
        routing.rows()
    }

    #[test]
    fn a_deck_whose_node_can_not_be_read_gets_the_connections_of_the_app_back() {
        let windows = [window("a", DECK_MODULE_ID)];
        for (kind, params) in [
            ("eq", r#"{"lowDb":null,"midDb":0,"highDb":0}"#),
            ("eq", r#"{"lowDb":12.5,"midDb":0,"highDb":0}"#),
            ("reverb", "{}"),
            ("gain", "{"),
        ] {
            for broken in [0, 1] {
                let mut rows = deck_through(gain("x"), gain("y"));
                rows.nodes[broken].kind = kind.to_owned();
                rows.nodes[broken].params = params.to_owned();

                let routing = settled(Routing::from_rows(rows), &windows);

                assert_eq!(routing.manual_ports, [], "{kind} {params} {broken}");
                let defaults = [auto("a", "host:master"), auto("a", "host:monitor")];
                assert_eq!(routing.edges[routing.edges.len() - 2..], defaults);
                assert!(
                    !routing.edges.contains(&manual("a", "node:x")),
                    "{kind} {broken}"
                );
            }
        }
        let mut to_a_meter = deck_through(gain("x"), gain("y"));
        to_a_meter.edges.push(stored::Edge {
            from: port_row(&port("host:master")),
            to: port_row(&port("node:gone#in")),
            ..to_a_meter.edges[0].clone()
        });
        let whole = Routing::from_rows(to_a_meter);
        assert_eq!(settled(whole.clone(), &windows), whole);
        assert_eq!(whole.manual_ports, [port("a")]);
    }

    #[test]
    fn what_was_kept_off_the_stream_stays_off_it_when_a_node_is_lost() {
        let silent = UtilityNode {
            params: UtilityParams::Gain { gain_db: None },
            ..gain("silent")
        };
        let the_monitor = [("a", "host:monitor")];
        let the_defaults = [("a", "host:master"), ("a", "host:monitor")];
        type Connections = [(&'static str, &'static str)];
        let cases: [(&Connections, &Connections); 11] = [
            // It was on the stream.
            (
                &[("a", "node:lost"), ("node:lost", "host:master")],
                &the_defaults,
            ),
            (
                &[
                    ("a", "node:y"),
                    ("node:y", "node:lost"),
                    ("node:lost", "bus:cue"),
                    ("bus:cue", "host:master"),
                ],
                &the_defaults,
            ),
            // It was only on the monitor.
            (
                &[("a", "node:lost"), ("node:lost", "host:monitor")],
                &the_monitor,
            ),
            (
                &[
                    ("a", "node:y"),
                    ("node:y", "node:lost"),
                    ("node:lost", "host:monitor"),
                ],
                &the_monitor,
            ),
            // Nobody heard it.
            (&[("a", "node:lost")], &the_monitor),
            (
                &[("a", "node:lost#sidechain"), ("node:lost", "host:master")],
                &the_monitor,
            ),
            (
                &[
                    ("a", "node:silent"),
                    ("node:silent", "node:lost"),
                    ("node:lost", "host:master"),
                ],
                &the_monitor,
            ),
            // The monitor is on the stream here.
            (&[("a", "node:lost"), ("host:monitor", "host:master")], &[]),
            // Something is left of it.
            (
                &[
                    ("a", "host:monitor"),
                    ("a", "node:lost"),
                    ("node:lost", "host:master"),
                ],
                &the_monitor,
            ),
            (
                &[
                    ("a", "node:y"),
                    ("node:y", "node:lost"),
                    ("node:y", "host:monitor"),
                    ("node:lost", "host:master"),
                ],
                &[("a", "node:y")],
            ),
            (
                &[("a", "bus:Gone"), ("bus:Gone", "host:master")],
                &the_defaults,
            ),
        ];
        for (stored, expected) in cases {
            let mut rows = Routing {
                buses: vec!["cue".parse().unwrap()],
                nodes: vec![gain("y"), silent.clone(), ducker("lost")],
                manual_ports: vec![port("a")],
                ..Routing::default()
            }
            .rows();
            rows.nodes[3].kind = "reverb".to_owned();
            let row = |node: &str, port: &str| stored::Port {
                node: node.to_owned(),
                port: port.to_owned(),
            };
            rows.edges = stored
                .iter()
                .map(|(from, to)| {
                    let (to, port) = to.split_once('#').unwrap_or((to, IN));
                    stored::Edge {
                        from: row(from, OUT),
                        to: row(to, port),
                        origin: Origin::Manual,
                        target_kind: match port {
                            SIDECHAIN => TargetKind::Sidechain,
                            _ => TargetKind::Input,
                        },
                    }
                })
                .collect();

            let routing = settled(Routing::from_rows(rows), &[window("a", DECK_MODULE_ID)]);

            let of_deck: Vec<(String, String)> = routing
                .edges
                .iter()
                .filter(|edge| edge.from == port("a"))
                .map(|edge| (edge.from.node.to_string(), edge.to.node.to_string()))
                .collect();
            let expected_edges: Vec<(String, String)> = expected
                .iter()
                .map(|(from, to)| (from.to_string(), to.to_string()))
                .collect();
            assert_eq!(of_deck, expected_edges, "{stored:?}");
            let is_default = expected == the_defaults;
            assert_eq!(routing.manual_ports.is_empty(), is_default, "{stored:?}");
            assert_eq!(routing.check(), Ok(()));
        }
    }

    #[test]
    fn a_node_of_a_value_that_it_can_not_have_is_refused() {
        let with = |name: &str, value: Value| {
            let mut exported = json!(full_routing());
            let nodes = exported["nodes"].as_array_mut().unwrap();
            let has_name = |node: &&mut Value| node["params"].get(name).is_some();
            let node = nodes.iter_mut().rev().find(has_name).unwrap();
            node["params"][name] = value;
            serde_json::from_value::<Routing>(exported).unwrap().check()
        };
        for (name, lowest, highest) in [
            ("lowDb", -24.0, 12.0),
            ("midDb", -24.0, 12.0),
            ("highDb", -24.0, 12.0),
            ("timeMs", 1.0, 2_000.0),
            ("feedback", 0.0, 0.95_f32),
            ("thresholdDb", -70.0, 0.0),
            ("depthDb", -60.0, 0.0),
            ("holdMs", 50.0, 5_000.0),
            ("targetDb", -30.0, -6.0),
            ("attackMs", 50.0, 10_000.0),
            ("releaseMs", 100.0, 30_000.0),
            ("maxGainDb", 0.0, 24.0),
            ("gateDb", -70.0, -20.0),
            ("gainDb", -200.0, 24.0),
        ] {
            assert_eq!(with(name, json!(lowest)), Ok(()), "{name}");
            assert_eq!(with(name, json!(highest)), Ok(()), "{name}");
            for value in [json!(1e39), json!(-1e39), json!(highest + 0.5)] {
                let refused = with(name, value).unwrap_err().to_string();
                assert!(refused.contains(name), "{refused}");
            }
        }
        assert!(with("timeMs", json!(0.5)).is_err());
        assert_eq!(with("gainDb", Value::Null), Ok(()));
    }

    #[test]
    fn more_nodes_than_a_layout_can_have_are_refused_whatever_kind_they_are() {
        let nodes = |count: usize| Routing {
            nodes: (0..count)
                .map(|number| match number % 2 {
                    0 => gain(&number.to_string()),
                    _ => ducker(&number.to_string()),
                })
                .collect(),
            ..Routing::default()
        };

        assert_eq!(nodes(64).check(), Ok(()));
        let refused = nodes(65).check().unwrap_err().to_string();
        assert!(refused.contains("64 nodes"), "{refused}");
    }

    #[test]
    fn the_store_has_the_routing_as_an_export_has_it() {
        let store = Store::new(1);
        register_interface(&store);

        let waiting = [WaitingPort {
            port: Endpoint::new(NodeId::Module("jingles".to_owned()), OUT),
            targets: vec![WaitingTarget {
                target: "com.alice.mixer?free".to_owned(),
                reason: WaitingReason::Taken,
            }],
        }];
        full_routing().publish(&waiting, &store);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut messages = runtime.block_on(store.subscribe(QUEUE_CAPACITY).messages());
        let StoreMessage::Snapshot { entries, .. } = messages.remove(0) else {
            panic!("a snapshot comes first");
        };
        assert_eq!(entries[0].instance, INSTANCE);
        assert_eq!(entries[0].interface, INTERFACE);
        let mut state = entries[0].state.clone();
        assert_eq!(
            state.remove("waiting"),
            Some(json!([{
                "port": {"node": "jingles", "port": "out"},
                "targets": [{"target": "com.alice.mixer?free", "reason": "taken"}]
            }]))
        );
        assert_eq!(Value::Object(state), json!(full_routing()));
    }
}
