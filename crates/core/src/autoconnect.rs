//! Where the app connects the ports that the user didn't connect by hand: to what each asks for
//! with `connect` in the manifest of its module, as far as that is there.
//!
//! Only the windows in their order, the plugins that are known and what the user made count. The
//! order in which any of it came doesn't.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use streamline_db::module_instances::ModuleInstance;
use streamline_plugin_api::{Connect, Manifest, PortKind, Target, interfaces};

use crate::layouts::{DECK_MODULE_ID, LOCAL_OUTPUT_MODULE_ID};
use crate::routing::{
    BuiltInPort, BuiltInTargets, Edge, Endpoint, HostNode, IN, MONITOR_OUTPUT, NodeId, OUT, Origin,
    Routing, TargetKind, built_in_ports, comes_after,
};

const MASTER: NodeId = NodeId::Host(HostNode::Master);
const MONITOR: NodeId = NodeId::Host(HostNode::Monitor);

/// The plugins, as far as the routing goes by them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plugins {
    /// Every plugin that was ever read here, by module id. One that is off, crashed or gone keeps
    /// its connections by this.
    pub read: BTreeMap<String, PluginPorts>,
    /// The ids of those that are installed, also when they are off. A plugin without a window is in
    /// every layout for as long as it is.
    pub installed: BTreeSet<String>,
}

/// What the manifest of a plugin says about its ports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPorts {
    pub has_window: bool,
    /// The names of the interfaces that it implements.
    pub implements: Vec<String>,
    pub ports: Vec<PluginPort>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPort {
    pub name: String,
    pub kind: PortKind,
    pub connect: Option<Connect>,
}

impl From<&Manifest> for PluginPorts {
    fn from(manifest: &Manifest) -> Self {
        let ports = manifest.ports.iter();
        PluginPorts {
            has_window: manifest.ui.is_some(),
            implements: manifest
                .implements
                .iter()
                .map(ToString::to_string)
                .collect(),
            ports: ports
                .map(|port| PluginPort {
                    name: port.name.clone(),
                    kind: port.kind,
                    connect: port.connect.clone(),
                })
                .collect(),
        }
    }
}

/// A port that the app connects, and what became of it.
#[derive(Debug, Clone, PartialEq)]
pub struct AutomaticPort {
    pub port: Endpoint,
    /// The other ends of what the port asked for. Another module can have asked for this port too,
    /// and that isn't here.
    pub connected_to: Vec<Endpoint>,
    /// What it would be connected to as soon as that can be.
    pub waits_for: Vec<WaitingTarget>,
}

/// A port that isn't connected to all it asks for, as the store has it.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct WaitingPort {
    pub port: Endpoint,
    pub targets: Vec<WaitingTarget>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
pub struct WaitingTarget {
    /// As the manifest has it, such as `com.alice.mixer`.
    pub target: String,
    pub reason: WaitingReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WaitingReason {
    /// There is no such bus or module in the layout, or the module has no port that fits.
    Missing,
    /// The user connected it by hand, or `?free` finds none without a connection.
    Taken,
    /// The sound would go round.
    Loop,
    /// The monitor would get on air: to the master, or to what an encoder hears. Only the user does
    /// that.
    MonitorOnAir,
}

/// The ports that ask for more than they have now.
pub fn waiting(ports: &[AutomaticPort]) -> Vec<WaitingPort> {
    let waiting = ports.iter().filter(|port| !port.waits_for.is_empty());
    waiting
        .map(|port| WaitingPort {
            port: port.port.clone(),
            targets: port.waits_for.clone(),
        })
        .collect()
}

/// The ports that the app has connected to something else since `before`. A port that wasn't there
/// then, or that was connected by hand, didn't move.
pub fn moved<'a>(before: &[AutomaticPort], now: &'a [AutomaticPort]) -> Vec<&'a AutomaticPort> {
    let has_moved = |port: &&AutomaticPort| {
        let was = before.iter().find(|was| was.port == port.port);
        was.is_some_and(|was| {
            let [was, is] = [was, port].map(|it| it.connected_to.iter().collect::<HashSet<_>>());
            was != is
        })
    };
    now.iter().filter(has_moved).collect()
}

/// Gives the connections of `routing`, which are those that the user made, and with them the ones that
/// the app makes. `earlier` has those that the app made before. They only count for a module that
/// was never read here: nobody knows its ports, so what was connected to it stays. `encoder_inputs` are
/// the nodes that an encoder hears.
pub(crate) fn connect(
    routing: &Routing,
    earlier: &[Edge],
    windows: &[ModuleInstance],
    plugins: &Plugins,
    encoder_inputs: &[NodeId],
) -> (Vec<Edge>, Vec<AutomaticPort>) {
    let modules = modules(windows, plugins, earlier);
    let manual_ports = routing.manual_ports.iter();
    let mut connector = Connector {
        routing,
        modules: &modules,
        manual_ports: manual_ports
            .filter(|port| matches!(port.node, NodeId::Module(_)))
            .collect(),
        connections: Connections::default(),
        without_monitor: Vec::new(),
    };
    for edge in &routing.edges {
        connector.connections.add(edge.clone());
    }
    let on_air = encoder_inputs.iter().chain([&MASTER]);
    let without_monitor = on_air.filter(|node| !connector.connections.is_heard_in(&MONITOR, node));
    connector.without_monitor = without_monitor.collect();
    let is_unknown = |node: &NodeId| {
        let mut modules = modules.iter();
        modules.any(|module| module.node == *node && module.ports.is_none())
    };
    let of_unknown = earlier
        .iter()
        .filter(|edge| is_unknown(&edge.from.node) || is_unknown(&edge.to.node));
    let mut of_unknown: Vec<&Edge> = of_unknown.collect();
    // In the order of the layout: when not all can stay, the order they were stored in doesn't decide.
    let place = |end: &Endpoint| {
        let place = modules.iter().position(|module| module.node == end.node);
        (place.ok_or_else(|| end.node.to_string()), end.port.clone())
    };
    of_unknown.sort_by_cached_key(|edge| (place(&edge.from), place(&edge.to)));
    for edge in of_unknown {
        // One that can't stay is gone.
        let _ = connector.make(edge.clone());
    }
    let ports = connector.connect_all();
    (connector.connections.edges, ports)
}

/// A module that has a place in the layout.
struct Module<'a> {
    /// Its window, or the module itself when it has none.
    node: NodeId,
    id: &'a str,
    /// `None` when the module was never read here.
    ports: Option<Vec<ModulePort<'a>>>,
    implements: Vec<&'a str>,
}

struct ModulePort<'a> {
    end: Endpoint,
    kind: PortKind,
    connect: Option<Cow<'a, Connect>>,
    /// The only window that a module in `connect` stands for.
    only_in: Option<NodeId>,
}

/// The windows in the order of the layout, and then the modules without one, by their id.
fn modules<'a>(
    windows: &'a [ModuleInstance],
    plugins: &'a Plugins,
    earlier: &'a [Edge],
) -> Vec<Module<'a>> {
    let of_plugin = |node: NodeId, id: &'a str, plugin: &'a PluginPorts| Module {
        ports: Some(
            plugin
                .ports
                .iter()
                .map(|port| ModulePort {
                    end: Endpoint::new(node.clone(), port.name.as_str()),
                    kind: port.kind,
                    connect: port.connect.as_ref().map(Cow::Borrowed),
                    only_in: None,
                })
                .collect(),
        ),
        node,
        id,
        implements: plugin.implements.iter().map(String::as_str).collect(),
    };
    let of_window = |window: &'a ModuleInstance| {
        let node = NodeId::Module(window.id.clone());
        let id = window.module_id.as_str();
        let built_in = built_in_ports(id);
        if !built_in.is_empty() {
            return Module::built_in(node, window, built_in);
        }
        match plugins.read.get(id) {
            Some(plugin) => of_plugin(node, id, plugin),
            None => Module::unknown(node, id),
        }
    };
    let without_window = plugins
        .read
        .iter()
        .filter(|(id, plugin)| !plugin.has_window && plugins.installed.contains(*id));
    let without_window =
        without_window.map(|(id, plugin)| of_plugin(NodeId::Module(id.clone()), id, plugin));
    // A module that was never read here can be one without a window. Only its id has a dot.
    let ends = earlier.iter().flat_map(|edge| [&edge.from, &edge.to]);
    let unknown: BTreeSet<&str> = ends
        .filter_map(|end| match &end.node {
            NodeId::Module(id) if id.contains('.') && !plugins.read.contains_key(id) => {
                Some(id.as_str())
            }
            _ => None,
        })
        .collect();
    let unknown = unknown.into_iter();
    let unknown = unknown.map(|id| Module::unknown(NodeId::Module(id.to_owned()), id));
    windows
        .iter()
        .map(of_window)
        .chain(without_window)
        .chain(unknown)
        .collect()
}

impl<'a> Module<'a> {
    fn unknown(node: NodeId, id: &'a str) -> Self {
        Module {
            node,
            id,
            ports: None,
            implements: Vec::new(),
        }
    }

    fn built_in(node: NodeId, window: &'a ModuleInstance, ports: &[BuiltInPort]) -> Self {
        let id = window.module_id.as_str();
        let ports = ports.iter().map(|port| {
            let (connect, only_in) = match port.connects_to {
                BuiltInTargets::Hosts(nodes) => {
                    let targets = nodes.iter().cloned().map(Target::Host);
                    (Connect::All(targets.collect()), None)
                }
                BuiltInTargets::OneLocalOutput => {
                    let output = LOCAL_OUTPUT_MODULE_ID.parse();
                    let connect = Connect::FirstOf {
                        first_of: vec![output.expect("it is a module")],
                        otherwise: vec![Target::Nothing],
                    };
                    (connect, monitor_output(window))
                }
            };
            ModulePort {
                end: Endpoint::new(node.clone(), port.name),
                kind: port.kind,
                connect: Some(Cow::Owned(connect)),
                only_in,
            }
        });
        Module {
            ports: Some(ports.collect()),
            node,
            id,
            implements: match id {
                DECK_MODULE_ID => vec![interfaces::DECK],
                _ => Vec::new(),
            },
        }
    }

    /// Whether the target can be about it. The interfaces of a module that was never read here aren't
    /// known.
    fn is_named_by(&self, target: &Target) -> bool {
        match target {
            Target::Module { module_id, .. } => self.id == module_id.as_str(),
            Target::Interface { interface, .. } => {
                self.ports.is_none() || self.implements.contains(&interface.to_string().as_str())
            }
            Target::Host(_) | Target::Nothing => false,
        }
    }
}

/// The Local Output window that the user picked in this Microphone window.
fn monitor_output(window: &ModuleInstance) -> Option<NodeId> {
    let settings: Value = serde_json::from_str(&window.settings_json).ok()?;
    let output = settings.get(MONITOR_OUTPUT)?.as_str()?;
    Some(NodeId::Module(output.to_owned()))
}

impl ModulePort<'_> {
    /// The connection to a port of another node, which is an input of this kind when this port is an
    /// output.
    fn edge_to(&self, other: Endpoint, input: PortKind) -> Edge {
        let own = self.end.clone();
        let (from, to, input) = match self.kind {
            PortKind::Output => (own, other, input),
            PortKind::Input | PortKind::Sidechain => (other, own, self.kind),
        };
        Edge {
            from,
            to,
            origin: Origin::Auto,
            target_kind: match input {
                PortKind::Sidechain => TargetKind::Sidechain,
                PortKind::Input | PortKind::Output => TargetKind::Input,
            },
        }
    }

    fn other_end<'e>(&self, edge: &'e Edge) -> &'e Endpoint {
        match self.kind {
            PortKind::Output => &edge.to,
            PortKind::Input | PortKind::Sidechain => &edge.from,
        }
    }
}

/// Makes the connections, one after the other.
struct Connector<'a> {
    routing: &'a Routing,
    modules: &'a [Module<'a>],
    /// Those of modules. A node of the app takes any connection.
    manual_ports: HashSet<&'a Endpoint>,
    connections: Connections,
    /// The nodes that are on air, without those that the user sends the monitor to by hand. The app may
    /// only do that where he does.
    without_monitor: Vec<&'a NodeId>,
}

impl Connector<'_> {
    fn connect_all(&mut self) -> Vec<AutomaticPort> {
        let ports = self
            .modules
            .iter()
            .flat_map(|module| &module.ports)
            .flatten();
        let ports = ports.filter(|port| !self.manual_ports.contains(&port.end));
        let ports: Vec<&ModulePort<'_>> = ports.collect();
        let mut done: Vec<_> = ports.iter().map(|port| self.connect(port)).collect();
        // After all that is asked for, which it could keep from being connected by making a loop.
        for (port, (is_done, automatic)) in ports.iter().zip(&mut done) {
            if port.kind == PortKind::Output && !*is_done {
                let monitor = Target::Host(HostNode::Monitor);
                self.reach_all(port, &[monitor], automatic);
            }
        }
        done.into_iter().map(|(_, automatic)| automatic).collect()
    }

    /// Connects the port to what it asks for, and tells whether any of that is there.
    fn connect(&mut self, port: &ModulePort<'_>) -> (bool, AutomaticPort) {
        let mut automatic = AutomaticPort {
            port: port.end.clone(),
            connected_to: Vec::new(),
            waits_for: Vec::new(),
        };
        let is_done = match port.connect.as_deref() {
            None => false,
            Some(Connect::All(targets)) => self.reach_all(port, targets, &mut automatic),
            Some(Connect::FirstOf {
                first_of,
                otherwise,
            }) => {
                let mut choices = first_of.iter();
                choices.any(|target| self.reach(port, target, &mut automatic))
                    || self.reach_all(port, otherwise, &mut automatic)
            }
        };
        (is_done, automatic)
    }

    /// Whether any of them is there.
    fn reach_all(
        &mut self,
        port: &ModulePort<'_>,
        targets: &[Target],
        automatic: &mut AutomaticPort,
    ) -> bool {
        let reached = targets
            .iter()
            .filter(|target| self.reach(port, target, automatic));
        reached.count() > 0
    }

    /// Whether the port has what the target names now. If not, it waits for it.
    fn reach(
        &mut self,
        port: &ModulePort<'_>,
        target: &Target,
        automatic: &mut AutomaticPort,
    ) -> bool {
        if *target == Target::Nothing {
            return true;
        }
        match self.find(port, target) {
            Ok(edge) => {
                let other = port.other_end(&edge);
                if !automatic.connected_to.contains(other) {
                    automatic.connected_to.push(other.clone());
                }
                true
            }
            Err(reason) => {
                automatic.waits_for.push(WaitingTarget {
                    target: target.to_string(),
                    reason,
                });
                false
            }
        }
    }

    /// Makes the connection to the target, or finds it when it is there already.
    fn find(&mut self, port: &ModulePort<'_>, target: &Target) -> Result<Edge, WaitingReason> {
        let mut edges = self.edges_to(port, target);
        if !target.is_free() {
            edges.truncate(1);
        }
        if edges.is_empty() {
            return Err(WaitingReason::Missing);
        }
        if let Some(edge) = edges.iter().find(|edge| self.connections.has(edge)) {
            return Ok(edge.clone());
        }
        if target.is_free() && target.port().is_none() {
            // A module without any connection goes first.
            let in_use = edges.iter().map(|edge| port.other_end(edge));
            let in_use = in_use.filter(|end| self.is_in_use(end));
            let in_use: HashSet<NodeId> = in_use.map(|end| end.node.clone()).collect();
            edges.sort_by_key(|edge| in_use.contains(&port.other_end(edge).node));
        }
        let mut reason = WaitingReason::Taken;
        for edge in edges {
            if target.is_free() && self.is_in_use(port.other_end(&edge)) {
                continue;
            }
            match self.make(edge.clone()) {
                Ok(()) => return Ok(edge),
                Err(WaitingReason::Taken) => {}
                Err(other) => reason = other,
            }
        }
        Err(reason)
    }

    /// The connections that the target can stand for: the windows in their order, and the ports of each
    /// in theirs.
    fn edges_to(&self, port: &ModulePort<'_>, target: &Target) -> Vec<Edge> {
        if let Target::Host(node) = target {
            let node = NodeId::Host(node.clone());
            let name = if port.kind == PortKind::Output {
                IN
            } else {
                OUT
            };
            let has_node = self.routing.has_node(&node);
            let end = has_node.then(|| Endpoint::new(node, name));
            return end
                .map(|end| port.edge_to(end, PortKind::Input))
                .into_iter()
                .collect();
        }
        let mut edges = Vec::new();
        for module in self
            .modules
            .iter()
            .filter(|module| module.is_named_by(target))
            .filter(|module| port.only_in.as_ref().is_none_or(|it| module.node == *it))
        {
            match &module.ports {
                Some(ports) => {
                    let ports = ports
                        .iter()
                        .filter(|other| fits(port.kind, other, target.port()));
                    edges.extend(ports.map(|other| port.edge_to(other.end.clone(), other.kind)));
                }
                None => {
                    let kept = self.connections.edges.iter().filter(|edge| {
                        let other = port.other_end(edge);
                        (edge.from == port.end || edge.to == port.end)
                            && other.node == module.node
                            && target
                                .port()
                                .is_none_or(|name| is_called(&other.port, name))
                    });
                    edges.extend(kept.cloned());
                }
            }
        }
        edges
    }

    fn is_in_use(&self, end: &Endpoint) -> bool {
        self.manual_ports.contains(end) || self.connections.in_use.contains(end)
    }

    /// Adds the connection, unless a port of it is one that the user connected, or it makes a loop or
    /// takes the monitor on air. An output that names nothing goes to the monitor, and may never be on
    /// the stream because of a plugin that listens there.
    fn make(&mut self, edge: Edge) -> Result<(), WaitingReason> {
        if [&edge.from, &edge.to]
            .iter()
            .any(|end| self.manual_ports.contains(*end))
        {
            return Err(WaitingReason::Taken);
        }
        if self.connections.makes_loop(&edge) {
            return Err(WaitingReason::Loop);
        }
        let mut without_monitor = self.without_monitor.iter();
        if edge.target_kind == TargetKind::Input
            && self.connections.is_heard_in(&MONITOR, &edge.from.node)
            && without_monitor.any(|node| self.connections.is_heard_in(&edge.to.node, node))
        {
            return Err(WaitingReason::MonitorOnAir);
        }
        self.connections.add(edge);
        Ok(())
    }
}

/// Whether a port of this kind can be connected to the other one. `name` is what it asks for.
fn fits(kind: PortKind, other: &ModulePort<'_>, name: Option<&str>) -> bool {
    let is_called = name.is_none_or(|name| is_called(&other.end.port, name));
    is_called
        && match (kind, other.kind) {
            (PortKind::Output, PortKind::Input) => true,
            // Only when it is asked for: a module that wants to be heard isn't by one that listens.
            (PortKind::Output, PortKind::Sidechain) => name.is_some(),
            (PortKind::Input | PortKind::Sidechain, PortKind::Output) => true,
            _ => false,
        }
}

/// `in` is the name of the port `in`, and of `in.a` and `in.b`.
fn is_called(port: &str, name: &str) -> bool {
    let rest = port.strip_prefix(name);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

type NextNodes = HashMap<NodeId, HashSet<NodeId>>;

#[derive(Default)]
struct Connections {
    edges: Vec<Edge>,
    ends: HashSet<(Endpoint, Endpoint)>,
    /// The nodes right after each.
    after: NextNodes,
    /// Those that its sound goes into. A sidechain only listens.
    heard_after: NextNodes,
    /// The inputs that something goes into, and the outputs that go to a module. An output is free for
    /// a module as long as only the app itself has it.
    in_use: HashSet<Endpoint>,
}

impl Connections {
    fn has(&self, edge: &Edge) -> bool {
        self.ends.contains(&(edge.from.clone(), edge.to.clone()))
    }

    /// A node with a sidechain can only play after what it listens to, so that counts too.
    fn makes_loop(&self, edge: &Edge) -> bool {
        is_after(&self.after, &edge.to.node, &edge.from.node)
    }

    /// As [`leads_to`](crate::routing::leads_to), without going over all connections.
    fn is_heard_in(&self, node: &NodeId, target: &NodeId) -> bool {
        is_after(&self.heard_after, node, target)
    }

    fn add(&mut self, edge: Edge) {
        if !self.ends.insert((edge.from.clone(), edge.to.clone())) {
            return;
        }
        let add_to = |next_nodes: &mut NextNodes| {
            let after = next_nodes.entry(edge.from.node.clone()).or_default();
            after.insert(edge.to.node.clone());
        };
        add_to(&mut self.after);
        if edge.target_kind == TargetKind::Input {
            add_to(&mut self.heard_after);
        }
        self.in_use.insert(edge.to.clone());
        if matches!(edge.to.node, NodeId::Module(_)) {
            self.in_use.insert(edge.from.clone());
        }
        self.edges.push(edge);
    }
}

/// Whether the target is the node, or comes after it.
fn is_after(next_nodes: &NextNodes, node: &NodeId, target: &NodeId) -> bool {
    comes_after(vec![node], target, |node| {
        next_nodes.get(node).into_iter().flatten().collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layouts::{LOCAL_OUTPUT_MODULE_ID, MICROPHONE_MODULE_ID};
    use crate::routing::{SELF_MONITOR, leads_to};

    const JINGLES: &str = "com.alice.jingles";
    const MIXER: &str = "com.alice.mixer";

    /// A layout, and what the app knows of the plugins.
    #[derive(Clone, Default)]
    struct Studio {
        windows: Vec<ModuleInstance>,
        plugins: Plugins,
        encoder_inputs: Vec<NodeId>,
        routing: Routing,
    }

    impl Studio {
        fn new(windows: &[(&str, &str)]) -> Self {
            let mut studio = Studio::default();
            for (id, module_id) in windows {
                studio.open(id, module_id);
            }
            studio
        }

        fn open(&mut self, id: &str, module_id: &str) {
            self.windows.push(ModuleInstance {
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
            });
        }

        fn close(&mut self, id: &str) {
            self.windows.retain(|window| window.id != id);
        }

        /// A plugin with these ports, as its manifest has them.
        fn with(mut self, module_id: &str, ports: &str) -> Self {
            self.read(module_id, plugin("window", "[]", ports));
            self
        }

        fn with_headless(mut self, module_id: &str, ports: &str) -> Self {
            self.read(module_id, plugin("headless", "[]", ports));
            self
        }

        fn read(&mut self, module_id: &str, ports: PluginPorts) {
            self.plugins.read.insert(module_id.to_owned(), ports);
            self.plugins.installed.insert(module_id.to_owned());
        }

        /// Into a sidechain when the name of the port says so.
        fn by_hand(&mut self, from: &str, to: &str) {
            let to = port(to, IN);
            let target_kind = if is_called(&to.port, "sc") {
                TargetKind::Sidechain
            } else {
                TargetKind::Input
            };
            self.routing.edges.push(Edge {
                from: port(from, OUT),
                to,
                origin: Origin::Manual,
                target_kind,
            });
        }

        /// The user connects both ports, and so the app leaves them alone.
        fn take_over(&mut self, from: &str, to: &str) {
            self.by_hand(from, to);
            let ports = [port(from, OUT), port(to, IN)];
            let of_modules = |port: &Endpoint| matches!(port.node, NodeId::Module(_));
            let ports = ports.into_iter().filter(of_modules);
            self.routing.manual_ports.extend(ports);
        }

        fn settle(&mut self) -> Vec<AutomaticPort> {
            let ports = self
                .routing
                .settle(&self.windows, &self.plugins, &self.encoder_inputs);
            assert_eq!(self.routing.check(), Ok(()));
            let edges = self.routing.edges.iter();
            let (by_hand, by_app): (Vec<&Edge>, Vec<&Edge>) =
                edges.partition(|edge| edge.origin == Origin::Manual);
            let everything = [by_hand.clone(), by_app].concat();
            for node in self.encoder_inputs.iter().chain([&MASTER]) {
                let is_by_hand = leads_to(&MONITOR, node, &by_hand);
                assert!(
                    is_by_hand || !leads_to(&MONITOR, node, &everything),
                    "{node}: {everything:?}"
                );
            }
            ports
        }

        /// The connections, such as `jingles → host:monitor`, with the port when it is another one than
        /// `in` or `out`.
        #[track_caller]
        fn assert_connected(&mut self, expected: &[&str]) {
            self.settle();
            assert_eq!(connections(&self.routing), expected);
        }

        /// The targets that ports wait for, such as `jingles: com.alice.mixer missing`.
        fn waiting(&mut self) -> Vec<String> {
            let ports = waiting(&self.settle());
            let texts = ports.iter().flat_map(|port| {
                port.targets.iter().map(|waiting| {
                    let port = name(&port.port);
                    format!("{port}: {} {:?}", waiting.target, waiting.reason)
                })
            });
            texts.collect()
        }
    }

    fn monitor_leads_to_master(edges: &[&Edge]) -> bool {
        leads_to(&MONITOR, &MASTER, edges)
    }

    fn plugin(kind: &str, implements: &str, ports: &str) -> PluginPorts {
        let ui = match kind {
            "window" => "[ui]\ndefaultSize = { width = 400, height = 300 }",
            _ => "",
        };
        let ports = ports.lines().filter(|line| !line.trim().is_empty());
        let ports = ports.map(|port| {
            format!(
                "[[ports]]\nlabel = \"Port\"\n{}\n",
                port.replace("; ", "\n")
            )
        });
        let manifest = format!(
            "id = \"com.alice.plugin\"\nname = \"Plugin\"\nversion = \"1.0.0\"\nauthor = \"Alice\"\n\
             hostApi = \"1\"\nkind = \"{kind}\"\nimplements = {implements}\n{ui}\n{}",
            ports.collect::<String>()
        );
        PluginPorts::from(&Manifest::parse(&manifest).unwrap())
    }

    /// An output with this `connect`.
    fn out(connect: &str) -> String {
        format!("name = \"out\"; type = \"output\"; connect = {connect}\n")
    }

    const PLAIN_OUT: &str = "name = \"out\"; type = \"output\"\n";
    const PLAIN_IN: &str = "name = \"in\"; type = \"input\"\n";
    /// The ports of a mixer.
    const TWO_IN: &str = "name = \"in.a\"; type = \"input\"\nname = \"in.b\"; type = \"input\"\n";

    fn port(text: &str, default: &str) -> Endpoint {
        let (node, port) = text.split_once('#').unwrap_or((text, default));
        Endpoint::new(node.parse().unwrap(), port)
    }

    fn name(port: &Endpoint) -> String {
        match port.port.as_str() {
            IN | OUT => port.node.to_string(),
            other => format!("{}#{other}", port.node),
        }
    }

    fn connections(routing: &Routing) -> Vec<String> {
        let edges = routing.edges.iter();
        edges
            .map(|edge| format!("{} → {}", name(&edge.from), name(&edge.to)))
            .collect()
    }

    fn naming_the_mixer() -> Studio {
        Studio::new(&[("jingles", JINGLES)])
            .with(JINGLES, &out("\"com.alice.mixer\""))
            .with(MIXER, &(PLAIN_IN.to_owned() + &out("\"host:master\"")))
    }

    #[test]
    fn an_output_with_nothing_named_goes_to_the_monitor_and_never_to_the_master() {
        let mut studio = Studio::new(&[("jingles", JINGLES)]).with(JINGLES, PLAIN_OUT);

        studio.assert_connected(&["jingles → host:monitor"]);
        assert_eq!(studio.waiting(), [""; 0]);
    }

    #[test]
    fn an_input_with_nothing_named_hears_silence() {
        let mut studio = Studio::new(&[("meter", MIXER)]).with(MIXER, PLAIN_IN);

        studio.assert_connected(&[]);
        assert_eq!(studio.waiting(), [""; 0]);
    }

    #[test]
    fn a_port_goes_to_the_nodes_of_the_app_that_it_names() {
        let mut studio = Studio::new(&[("jingles", JINGLES), ("meter", MIXER)])
            .with(JINGLES, &out(r#"["host:master", "bus:cue"]"#))
            .with(
                MIXER,
                r#"name = "in"; type = "input"; connect = "host:master""#,
            );
        studio.routing.buses = vec!["cue".parse().unwrap()];

        studio.assert_connected(&[
            "jingles → host:master",
            "jingles → bus:cue",
            "host:master → meter",
        ]);
    }

    #[test]
    fn an_output_waits_on_the_monitor_until_the_module_it_names_is_there() {
        let mut studio = naming_the_mixer();
        studio.assert_connected(&["jingles → host:monitor"]);
        assert_eq!(studio.waiting(), ["jingles: com.alice.mixer Missing"]);

        studio.open("mixer", MIXER);
        studio.assert_connected(&["jingles → mixer", "mixer → host:master"]);
        assert_eq!(studio.waiting(), [""; 0]);
    }

    #[test]
    fn the_next_window_of_a_module_takes_over_when_the_first_one_closes_and_then_the_monitor() {
        let mut studio = naming_the_mixer();
        studio.open("second", MIXER);
        studio.windows.swap(0, 1);
        studio.open("third", MIXER);
        let of_mixers = [
            "second → host:master",
            "jingles → second",
            "third → host:master",
        ];
        studio.assert_connected(&of_mixers);

        studio.close("second");
        studio.assert_connected(&["jingles → third", "third → host:master"]);

        studio.close("third");
        studio.assert_connected(&["jingles → host:monitor"]);
    }

    #[test]
    fn a_module_id_is_its_first_port_that_fits_and_a_port_can_be_named() {
        let ports = "name = \"sc\"; type = \"sidechain\"\n".to_owned() + PLAIN_OUT + TWO_IN;
        let connected_to = |target: &str| {
            let mut studio = Studio::new(&[("mixer", MIXER), ("jingles", JINGLES)])
                .with(MIXER, &ports)
                .with(JINGLES, &out(&format!("{target:?}")));
            studio.settle();
            let mut edges = studio.routing.edges.into_iter();
            let edge = edges.find(|edge| name(&edge.from) == "jingles").unwrap();
            (name(&edge.to), edge.target_kind)
        };

        for (target, node, kind) in [
            (MIXER, "mixer#in.a", TargetKind::Input),
            ("com.alice.mixer#in.b", "mixer#in.b", TargetKind::Input),
            ("com.alice.mixer#in", "mixer#in.a", TargetKind::Input),
            ("com.alice.mixer#sc", "mixer#sc", TargetKind::Sidechain),
            // They don't fit.
            ("com.alice.mixer#out", "host:monitor", TargetKind::Input),
            ("com.alice.mixer#i", "host:monitor", TargetKind::Input),
        ] {
            assert_eq!(connected_to(target), (node.to_owned(), kind), "{target}");
        }
    }

    #[test]
    fn an_input_gets_the_first_output_of_the_module_that_it_names() {
        let listens = |kind: &str, target: &str| {
            format!("name = \"in\"; type = \"{kind}\"; connect = \"{target}\"")
        };
        let mut studio = Studio::new(&[
            ("ducker", MIXER),
            ("mic", MICROPHONE_MODULE_ID),
            ("deck", DECK_MODULE_ID),
            ("tap", JINGLES),
        ])
        .with(MIXER, &listens("sidechain", MICROPHONE_MODULE_ID))
        .with(
            JINGLES,
            &listens("input", "interface:streamline:deck@1#out"),
        );

        studio.assert_connected(&[
            "mic → ducker",
            "mic → host:master",
            "deck → host:master",
            "deck → host:monitor",
            "deck → tap",
        ]);
        let kinds = studio.routing.edges.iter().map(|edge| edge.target_kind);
        let sidechains = kinds.filter(|kind| *kind == TargetKind::Sidechain);
        assert_eq!(sidechains.count(), 1);
    }

    #[test]
    fn of_a_list_what_is_there_is_connected_and_the_monitor_only_when_nothing_is() {
        let list = out(r#"["com.alice.mixer", "bus:cue", "host:master"]"#);
        let mut studio = naming_the_mixer().with(JINGLES, &list);
        studio.assert_connected(&["jingles → host:master"]);
        assert_eq!(
            studio.waiting(),
            [
                "jingles: com.alice.mixer Missing",
                "jingles: bus:cue Missing"
            ]
        );
        studio.open("mixer", MIXER);
        studio.assert_connected(&[
            "jingles → mixer",
            "jingles → host:master",
            "mixer → host:master",
        ]);

        let mut studio =
            naming_the_mixer().with(JINGLES, &out(r#"["com.alice.mixer", "bus:cue"]"#));
        studio.assert_connected(&["jingles → host:monitor"]);
    }

    #[test]
    fn a_first_choice_is_the_first_that_is_there_and_else_all_of_the_others() {
        let choice =
            r#"{ firstOf = ["com.alice.mixer", "bus:cue"], else = ["host:master", "bus:air"] }"#;
        let mut studio = naming_the_mixer().with(JINGLES, &out(choice));
        studio.assert_connected(&["jingles → host:master"]);
        assert_eq!(
            studio.waiting(),
            [
                "jingles: com.alice.mixer Missing",
                "jingles: bus:cue Missing",
                "jingles: bus:air Missing",
            ]
        );

        studio.routing.buses = vec!["cue".parse().unwrap()];
        studio.assert_connected(&["jingles → bus:cue"]);
        assert_eq!(studio.waiting(), ["jingles: com.alice.mixer Missing"]);

        studio.open("mixer", MIXER);
        studio.assert_connected(&["jingles → mixer", "mixer → host:master"]);
        assert_eq!(studio.waiting(), [""; 0]);

        for last in [r#"else = ["bus:air"]"#, ""] {
            let choice =
                format!("{{ firstOf = [\"com.alice.other\"], {last} }}").replace(", }", " }");
            let mut studio = naming_the_mixer().with(JINGLES, &out(&choice));
            studio.assert_connected(&["jingles → host:monitor"]);
        }
    }

    #[test]
    fn an_output_that_asks_for_nothing_gets_nothing() {
        let mut studio = naming_the_mixer().with(JINGLES, &out("\"none\""));
        studio.assert_connected(&[]);

        let or_nothing = out(r#"{ firstOf = ["com.alice.mixer"], else = ["none"] }"#);
        let mut studio = studio.with(JINGLES, &or_nothing);
        studio.assert_connected(&[]);
        assert_eq!(studio.waiting(), ["jingles: com.alice.mixer Missing"]);
    }

    #[test]
    fn windows_that_ask_for_a_free_module_get_one_each_and_then_a_free_port() {
        let free = out("\"com.alice.mixer?free\"");
        let windows = ["m1", "m2"].map(|id| (id, MIXER));
        let sources = ["a", "b", "c", "d", "e"].map(|id| (id, JINGLES));
        let mut studio = Studio::new(&[&windows[..], &sources[..]].concat())
            .with(JINGLES, &free)
            .with(MIXER, TWO_IN);

        studio.assert_connected(&[
            "a → m1#in.a",
            "b → m2#in.a",
            "c → m1#in.b",
            "d → m2#in.b",
            "e → host:monitor",
        ]);
        assert_eq!(studio.waiting(), ["e: com.alice.mixer?free Taken"]);

        studio.close("a");
        studio.assert_connected(&["b → m1#in.a", "c → m2#in.a", "d → m1#in.b", "e → m2#in.b"]);
    }

    /// The decks ask for a crossfader this way later.
    #[test]
    fn free_ports_of_an_interface_go_by_the_order_of_the_windows_and_then_of_the_ports() {
        const CROSSFADER: &str = "com.bob.crossfader";
        let deck = out(
            r#"{ firstOf = ["interface:com.alice:crossfader@1#in?free"], else = ["host:master", "host:monitor"] }"#,
        );
        let mut studio = Studio::new(&[
            ("a", JINGLES),
            ("b", JINGLES),
            ("c", JINGLES),
            ("aux", JINGLES),
        ])
        .with(JINGLES, &deck);
        studio.read(
            CROSSFADER,
            plugin(
                "window",
                r#"["com.alice:crossfader@1"]"#,
                &(PLAIN_OUT.to_owned() + TWO_IN),
            ),
        );
        studio.open("x1", CROSSFADER);
        studio.open("x2", CROSSFADER);

        // The user put something on one of them.
        studio.by_hand("host:monitor", "x1#in.b");
        studio.routing.manual_ports.push(port("x1#out", OUT));

        studio.assert_connected(&[
            "host:monitor → x1#in.b",
            "a → x1#in.a",
            "b → x2#in.a",
            "c → x2#in.b",
            "aux → host:master",
            "aux → host:monitor",
            "x2 → host:monitor",
        ]);
    }

    #[test]
    fn another_major_version_of_an_interface_is_another_one() {
        let target = |major: u32| out(&format!("\"interface:com.alice:mixer@{major}#in\""));
        for (major, connected) in [(1, "jingles → mixer"), (2, "jingles → host:monitor")] {
            let mut studio = Studio::new(&[("jingles", JINGLES), ("mixer", "com.bob.mixer")])
                .with(JINGLES, &target(major));
            let implements = r#"["com.alice:mixer@1"]"#;
            studio.read("com.bob.mixer", plugin("window", implements, PLAIN_IN));
            studio.assert_connected(&[connected]);
        }
    }

    #[test]
    fn what_a_user_connected_by_hand_stays_as_it_is_whatever_a_module_asks() {
        let mut studio = naming_the_mixer();
        studio.open("mixer", MIXER);
        studio.by_hand("jingles", "host:master");
        studio.routing.manual_ports.push(port("jingles", OUT));
        studio.assert_connected(&["jingles → host:master", "mixer → host:master"]);
        assert_eq!(studio.waiting(), [""; 0]);

        // Also with nothing on it, and also the port that another one asks for.
        let mut studio = naming_the_mixer();
        studio.open("mixer", MIXER);
        studio.routing.manual_ports.push(port("mixer", IN));
        studio.assert_connected(&["mixer → host:master", "jingles → host:monitor"]);
        assert_eq!(studio.waiting(), ["jingles: com.alice.mixer Taken"]);

        // Reset to defaults.
        studio.routing.manual_ports.clear();
        studio.assert_connected(&["jingles → mixer", "mixer → host:master"]);
    }

    #[test]
    fn a_target_that_the_user_already_connected_counts_as_reached() {
        let mut studio = naming_the_mixer();
        studio.open("mixer", MIXER);
        studio.by_hand("jingles", "mixer");
        studio.routing.manual_ports.push(port("mixer", IN));

        studio.assert_connected(&["jingles → mixer", "mixer → host:master"]);
        assert_eq!(studio.waiting(), [""; 0]);
    }

    #[test]
    fn a_plugin_that_listens_and_plays_is_never_put_in_a_loop() {
        let listens = "name = \"in\"; type = \"input\"; connect = \"host:monitor\"\n";
        let mut studio =
            Studio::new(&[("fx", MIXER)]).with(MIXER, &(PLAIN_OUT.to_owned() + listens));
        studio.assert_connected(&["host:monitor → fx"]);
        assert_eq!(studio.waiting(), ["fx: host:monitor Loop"]);

        // Itself.
        let mut studio = Studio::new(&[("fx", MIXER), ("spare", MIXER)])
            .with(MIXER, &(PLAIN_IN.to_owned() + &out("\"com.alice.mixer\"")));
        studio.assert_connected(&["spare → fx", "fx → host:monitor"]);
        assert_eq!(studio.waiting(), ["fx: com.alice.mixer Loop"]);

        // Each other, the second one also over what it only listens to.
        let sidechain = "name = \"sc\"; type = \"sidechain\"\n";
        let mut studio = Studio::new(&[("one", JINGLES), ("two", MIXER)])
            .with(
                JINGLES,
                &(PLAIN_IN.to_owned() + &out("\"com.alice.mixer#sc\"")),
            )
            .with(
                MIXER,
                &(sidechain.to_owned() + &out("\"com.alice.jingles\"")),
            );
        studio.assert_connected(&["one → two#sc", "two → host:monitor"]);
        assert_eq!(studio.waiting(), ["two: com.alice.jingles Loop"]);
    }

    #[test]
    fn a_connection_by_hand_never_makes_a_loop_with_one_of_the_app() {
        let mut studio = naming_the_mixer();
        studio.read(
            JINGLES,
            plugin(
                "window",
                "[]",
                &(PLAIN_IN.to_owned() + &out("\"com.alice.mixer\"")),
            ),
        );
        studio.open("mixer", MIXER);
        studio.by_hand("mixer", "jingles");

        studio.assert_connected(&[
            "mixer → jingles",
            "mixer → host:master",
            "jingles → host:monitor",
        ]);
        assert_eq!(studio.waiting(), ["jingles: com.alice.mixer Loop"]);
    }

    #[test]
    fn a_free_module_that_would_make_a_loop_is_passed_over() {
        let chain = PLAIN_IN.to_owned() + &out("\"com.alice.mixer?free\"");
        let mut studio =
            Studio::new(&[("one", MIXER), ("two", MIXER), ("three", MIXER)]).with(MIXER, &chain);

        studio.assert_connected(&["one → two", "two → three", "three → host:monitor"]);
        assert_eq!(studio.waiting(), ["three: com.alice.mixer?free Loop"]);
    }

    #[test]
    fn a_module_without_a_window_is_in_every_layout_for_as_long_as_it_is_installed() {
        let mut studio = Studio::new(&[("jingles", JINGLES)])
            .with(JINGLES, &out("\"com.alice.fx\""))
            .with_headless(
                "com.alice.fx",
                &(PLAIN_IN.to_owned() + &out("\"host:master\"")),
            );
        studio.assert_connected(&["jingles → com.alice.fx", "com.alice.fx → host:master"]);

        studio.plugins.installed.remove("com.alice.fx");
        studio.assert_connected(&["jingles → host:monitor"]);
        assert_eq!(studio.waiting(), ["jingles: com.alice.fx Missing"]);
    }

    #[test]
    fn a_module_that_was_removed_keeps_the_connections_of_its_windows() {
        let mut studio = naming_the_mixer();
        studio.open("mixer", MIXER);
        studio.settle();
        let before = studio.routing.clone();

        studio.plugins.installed.clear();
        studio.settle();

        assert_eq!(studio.routing, before);
    }

    #[test]
    fn what_was_connected_to_a_module_that_nobody_knows_here_stays() {
        let mut known = Studio::new(&[("jingles", JINGLES), ("free", JINGLES), ("mixer", MIXER)])
            .with(JINGLES, &out(r#"["com.alice.mixer?free", "com.alice.fx"]"#))
            .with(MIXER, &(TWO_IN.to_owned() + &out("\"host:master\"")))
            .with_headless("com.alice.fx", PLAIN_IN);
        known.settle();
        let everything = [
            "jingles → mixer#in.a",
            "jingles → com.alice.fx",
            "free → mixer#in.b",
            "free → com.alice.fx",
            "mixer → host:master",
        ];
        assert_eq!(connections(&known.routing), everything);

        for gone in [
            &[MIXER, "com.alice.fx"][..],
            &[MIXER],
            &[JINGLES],
            &[JINGLES, MIXER, "com.alice.fx"],
        ] {
            let mut studio = known.clone();
            for module_id in gone {
                studio.plugins.read.remove(*module_id);
            }
            studio.settle();
            let mut stayed = connections(&studio.routing);
            stayed.sort();
            let mut expected = everything;
            expected.sort();
            assert_eq!(stayed, expected, "{gone:?}");
            assert_eq!(studio.waiting(), [""; 0], "{gone:?}");
        }

        // It isn't kept when its window goes, or when the user takes it over.
        let mut studio = known.clone();
        studio.plugins.read.remove(MIXER);
        studio.routing.manual_ports.push(port("mixer#in.a", IN));
        studio.close("free");
        studio.assert_connected(&["mixer → host:master", "jingles → com.alice.fx"]);
    }

    #[test]
    fn a_new_port_does_not_guess_the_ports_of_a_module_that_nobody_knows() {
        let mut studio = Studio::new(&[("mixer", MIXER), ("jingles", JINGLES)])
            .with(JINGLES, &out("\"com.alice.mixer\""));

        studio.assert_connected(&["jingles → host:monitor"]);
        assert_eq!(studio.waiting(), ["jingles: com.alice.mixer Missing"]);
    }

    /// The sound is in the monitor before the button is down. The engine goes by this when it keeps
    /// that away from the master, also when the user makes the path.
    #[test]
    fn a_plugin_between_the_monitor_and_the_master_leads_a_microphone_to_the_stream() {
        let ports = PLAIN_IN.to_owned() + PLAIN_OUT;
        let mut studio =
            Studio::new(&[("mic", MICROPHONE_MODULE_ID), ("fx", MIXER)]).with(MIXER, &ports);
        studio.take_over("mic#monitor", "host:monitor");
        studio.take_over("host:monitor", "fx");
        studio.take_over("fx", "host:master");
        studio.settle();

        let edges: Vec<&Edge> = studio.routing.edges.iter().collect();
        let of_dj = edges.iter().find(|edge| edge.from.port == SELF_MONITOR);
        let master = NodeId::Host(HostNode::Master);
        assert!(leads_to(&of_dj.unwrap().to.node, &master, &edges));
    }

    const TAP: &str = "com.alice.tap";
    const HEARS_THE_MONITOR: &str = "name = \"in\"; type = \"input\"; connect = \"host:monitor\"\n";

    /// Jingles that name nothing, and a plugin that sends what the user hears to the streams.
    fn with_a_tap(windows: &[(&str, &str)]) -> Studio {
        let tap = HEARS_THE_MONITOR.to_owned() + &out("\"host:master\"");
        Studio::new(windows)
            .with(JINGLES, PLAIN_OUT)
            .with(TAP, &tap)
    }

    #[test]
    fn an_output_that_names_nothing_does_not_get_to_the_master_through_a_plugin() {
        for windows in [
            [("tap", TAP), ("jingles", JINGLES)],
            [("jingles", JINGLES), ("tap", TAP)],
        ] {
            let mut studio = with_a_tap(&windows);
            studio.assert_connected(&["host:monitor → tap", "jingles → host:monitor"]);
            assert_eq!(
                studio.waiting(),
                ["tap: host:master MonitorOnAir", "tap: host:monitor Loop"]
            );
        }

        // The port that comes last in the manifest is the one that waits.
        let out_first = out("\"host:master\"") + HEARS_THE_MONITOR;
        let mut studio = with_a_tap(&[("tap", TAP), ("jingles", JINGLES)]).with(TAP, &out_first);
        studio.assert_connected(&["tap → host:master", "jingles → host:monitor"]);
        assert_eq!(studio.waiting(), ["tap: host:monitor MonitorOnAir"]);
    }

    #[test]
    fn a_chain_of_plugins_and_a_bus_does_not_take_the_monitor_to_the_master() {
        const SENDER: &str = "com.alice.sender";
        const LISTENER: &str = "com.alice.listener";
        let to_bus = HEARS_THE_MONITOR.to_owned() + &out("\"bus:cue\"");
        let from_bus = "name = \"in\"; type = \"input\"; connect = \"bus:cue\"\n".to_owned()
            + &out("\"host:master\"");
        let chain = |windows| {
            let mut studio = Studio::new(windows)
                .with(SENDER, &to_bus)
                .with(LISTENER, &from_bus);
            studio.routing.buses = vec!["cue".parse().unwrap()];
            studio
        };

        let mut studio = chain(&[("sender", SENDER), ("listener", LISTENER)]);
        studio.assert_connected(&[
            "host:monitor → sender",
            "sender → bus:cue",
            "bus:cue → listener",
        ]);
        assert_eq!(
            studio.waiting(),
            [
                "listener: host:master MonitorOnAir",
                "listener: host:monitor Loop"
            ]
        );

        let mut studio = chain(&[("listener", LISTENER), ("sender", SENDER)]);
        studio.assert_connected(&[
            "bus:cue → listener",
            "listener → host:master",
            "host:monitor → sender",
        ]);
        assert_eq!(
            studio.waiting(),
            ["sender: bus:cue MonitorOnAir", "sender: host:monitor Loop"]
        );
    }

    #[test]
    fn what_falls_back_to_the_monitor_when_a_mixer_closes_does_not_get_to_the_master() {
        let mut studio = naming_the_mixer();
        let tap = HEARS_THE_MONITOR.to_owned() + &out("\"host:master\"");
        studio.read(TAP, plugin("window", "[]", &tap));
        studio.open("mixer", MIXER);
        studio.open("tap", TAP);
        studio.assert_connected(&[
            "jingles → mixer",
            "mixer → host:master",
            "host:monitor → tap",
        ]);

        studio.close("mixer");

        studio.assert_connected(&["host:monitor → tap", "jingles → host:monitor"]);
    }

    #[test]
    fn a_free_port_that_would_take_the_monitor_to_the_master_is_passed_over() {
        let sends = HEARS_THE_MONITOR.to_owned() + &out("\"com.alice.mixer?free\"");
        let mut studio = Studio::new(&[("mixer", MIXER), ("tap", TAP), ("spare", MIXER)])
            .with(MIXER, &(PLAIN_IN.to_owned() + PLAIN_OUT))
            .with(TAP, &sends);
        studio.take_over("mixer", "host:master");
        studio.routing.manual_ports.push(port("spare", OUT));

        studio.assert_connected(&["mixer → host:master", "host:monitor → tap", "tap → spare"]);
    }

    #[test]
    fn only_the_user_takes_the_monitor_to_the_master() {
        // One half by hand: the app doesn't make the other half.
        for (from, to, waiting) in [
            (
                "tap",
                "host:master",
                &["tap: host:monitor MonitorOnAir"][..],
            ),
            (
                "host:monitor",
                "tap",
                &["tap: host:master MonitorOnAir", "tap: host:monitor Loop"],
            ),
        ] {
            let mut studio = with_a_tap(&[("jingles", JINGLES), ("tap", TAP)]);
            studio.take_over(from, to);
            let by_hand = format!("{from} → {to}");
            studio.assert_connected(&[&by_hand, "jingles → host:monitor"]);
            assert_eq!(studio.waiting(), waiting);
        }

        // All of it by hand: the others are connected as they ask.
        let mut studio = with_a_tap(&[("jingles", JINGLES), ("tap", TAP), ("second", TAP)]);
        studio.take_over("host:monitor", "tap");
        studio.take_over("tap", "host:master");
        studio.assert_connected(&[
            "host:monitor → tap",
            "tap → host:master",
            "host:monitor → second",
            "second → host:master",
            "jingles → host:monitor",
        ]);
        assert_eq!(studio.waiting(), [""; 0]);
    }

    #[test]
    fn what_an_encoder_hears_does_not_get_the_monitor_through_a_plugin() {
        const SENDER: &str = "com.alice.sender";
        let to_bus = HEARS_THE_MONITOR.to_owned() + &out("\"bus:cue\"");
        let sender = || {
            let mut studio = Studio::new(&[("sender", SENDER), ("jingles", JINGLES)])
                .with(SENDER, &to_bus)
                .with(JINGLES, PLAIN_OUT);
            studio.routing.buses = vec!["cue".parse().unwrap()];
            studio
        };
        let connected = ["host:monitor → sender", "sender → bus:cue"];
        let mut studio = sender();
        studio.assert_connected(&[connected[0], connected[1], "jingles → host:monitor"]);

        // The encoder hears the bus after the plugin, or the plugin itself.
        studio.encoder_inputs = vec!["bus:cue".parse().unwrap()];
        studio.assert_connected(&[connected[0], "jingles → host:monitor"]);
        assert_eq!(
            studio.waiting(),
            ["sender: bus:cue MonitorOnAir", "sender: host:monitor Loop"]
        );
        studio.encoder_inputs = vec!["sender".parse().unwrap()];
        studio.assert_connected(&[connected[1], "jingles → host:monitor"]);
        assert_eq!(studio.waiting(), ["sender: host:monitor MonitorOnAir"]);

        // One that hears something else doesn't matter.
        studio.encoder_inputs = vec!["jingles".parse().unwrap(), MASTER];
        studio.assert_connected(&[connected[0], connected[1], "jingles → host:monitor"]);
        assert_eq!(studio.waiting(), [""; 0]);
    }

    #[test]
    fn only_the_user_takes_the_monitor_to_an_encoder_and_that_opens_no_way_to_the_master() {
        let mut studio = with_a_tap(&[("tap", TAP), ("second", TAP), ("jingles", JINGLES)]);
        studio.encoder_inputs = vec!["tap".parse().unwrap()];
        studio.assert_connected(&[
            "tap → host:master",
            "host:monitor → second",
            "jingles → host:monitor",
        ]);

        studio.take_over("host:monitor", "tap");
        studio.assert_connected(&[
            "host:monitor → tap",
            "host:monitor → second",
            "jingles → host:monitor",
        ]);
        let of_tap = "tap: host:master MonitorOnAir";
        assert!(studio.waiting().contains(&of_tap.to_owned()));
    }

    const DUCKER: &str = "com.alice.ducker";

    #[test]
    fn a_sidechain_by_hand_does_not_let_the_app_take_the_monitor_to_the_master() {
        let ports = "name = \"sc\"; type = \"sidechain\"\n".to_owned() + PLAIN_IN + PLAIN_OUT;
        let windows = [("ducker", DUCKER), ("tap", TAP), ("jingles", JINGLES)];
        let mut studio = with_a_tap(&windows).with(DUCKER, &ports);
        studio.take_over("host:monitor", "ducker#sc");
        studio.take_over("ducker", "host:master");

        studio.assert_connected(&[
            "host:monitor → ducker#sc",
            "ducker → host:master",
            "host:monitor → tap",
            "jingles → host:monitor",
        ]);
        assert_eq!(
            studio.waiting(),
            ["tap: host:master MonitorOnAir", "tap: host:monitor Loop"]
        );
    }

    #[test]
    fn a_plugin_that_only_listens_to_the_monitor_may_play_on_the_master() {
        let sidechain =
            |target: &str| format!("name = \"sc\"; type = \"sidechain\"; connect = \"{target}\"\n");
        let to_master = out("\"host:master\"");
        for ports in [
            sidechain("host:monitor") + &to_master,
            to_master.clone() + &sidechain("host:monitor"),
        ] {
            let mut studio =
                with_a_tap(&[("ducker", DUCKER), ("jingles", JINGLES)]).with(DUCKER, &ports);
            studio.settle();
            let mut connected = connections(&studio.routing);
            connected.sort();
            assert_eq!(
                connected,
                [
                    "ducker → host:master",
                    "host:monitor → ducker#sc",
                    "jingles → host:monitor",
                ]
            );
            assert_eq!(studio.waiting(), [""; 0]);
        }

        // Also when the monitor gets to the sidechain through another plugin.
        let mut studio = Studio::new(&[("tap", TAP), ("ducker", DUCKER)])
            .with(TAP, &(HEARS_THE_MONITOR.to_owned() + &out("\"none\"")))
            .with(DUCKER, &(sidechain(TAP) + &to_master));
        studio.assert_connected(&[
            "host:monitor → tap",
            "tap → ducker#sc",
            "ducker → host:master",
        ]);
    }

    #[test]
    fn a_module_that_nobody_knows_does_not_keep_the_monitor_on_the_master_either() {
        let edges = ["host:monitor → tap", "tap → host:master", "other → tap"];
        for order in [[0, 1, 2], [1, 0, 2], [2, 1, 0], [2, 0, 1]] {
            let mut studio = Studio::new(&[("tap", TAP), ("other", TAP)]);
            for index in order {
                let (from, to) = edges[index].split_once(" → ").unwrap();
                studio.by_hand(from, to);
                studio.routing.edges.last_mut().unwrap().origin = Origin::Auto;
            }

            studio.assert_connected(&["tap → host:master", "other → tap"]);
        }
    }

    #[test]
    fn only_a_port_that_goes_to_something_else_has_moved() {
        let mut studio = naming_the_mixer();
        studio.open("deck", DECK_MODULE_ID);
        studio.open("speakers", LOCAL_OUTPUT_MODULE_ID);
        let before = studio.settle();
        let moved_to = |ports: &[AutomaticPort], before: &[AutomaticPort]| -> Vec<String> {
            let ports = moved(before, ports).into_iter();
            ports
                .map(|it| {
                    let to: Vec<String> = it.connected_to.iter().map(name).collect();
                    format!("{} → {}", name(&it.port), to.join(", "))
                })
                .collect()
        };
        assert_eq!(moved_to(&studio.settle(), &before), [""; 0]);

        // The mixer is new, so its own port hasn't moved.
        studio.open("mixer", MIXER);
        let with_mixer = studio.settle();
        assert_eq!(moved_to(&with_mixer, &before), ["jingles → mixer"]);

        studio.open("second", MIXER);
        studio.open("deck 2", DECK_MODULE_ID);
        assert_eq!(moved_to(&studio.settle(), &with_mixer), [""; 0]);

        studio.close("mixer");
        assert_eq!(
            moved_to(&studio.settle(), &with_mixer),
            ["jingles → second"]
        );

        // The user did this.
        studio.routing.manual_ports.push(port("jingles", OUT));
        assert_eq!(moved_to(&studio.settle(), &with_mixer), [""; 0]);
    }

    /// Any number below `limit`, always the same ones in the same order.
    struct Dice(u64);

    impl Dice {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }

        fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[self.below(items.len())]
        }
    }

    const RULES: [&str; 14] = [
        "\"host:master\"",
        "\"host:monitor\"",
        "\"bus:cue\"",
        "\"bus:gone\"",
        "\"none\"",
        "\"com.p0.x\"",
        "\"com.p1.x?free\"",
        "\"com.p2.x#in\"",
        "\"com.p3.x\"",
        "\"streamline.deck\"",
        r#"["com.p1.x", "com.p3.x", "host:master"]"#,
        r#"["com.p0.x?free", "com.p9.x"]"#,
        r#"{ firstOf = ["interface:com.p:mix@1#in?free"], else = ["host:master", "host:monitor"] }"#,
        r#"{ firstOf = ["com.p9.x", "com.p2.x#sc"], else = ["com.p1.x?free"] }"#,
    ];

    fn random_plugin(dice: &mut Dice) -> PluginPorts {
        let mut ports = String::new();
        for index in 0..dice.below(6) {
            let (name, kind) =
                *dice.pick(&[("in", "input"), ("out", "output"), ("sc", "sidechain")]);
            let connect = match dice.below(5) {
                0 => String::new(),
                // Often enough for a path from the monitor to the master.
                1 | 2 => format!("; connect = {}", dice.pick(&RULES[..3])),
                _ => format!("; connect = {}", dice.pick(&RULES)),
            };
            ports += &format!("name = \"{name}.p{index}\"; type = \"{kind}\"{connect}\n");
        }
        let kind = dice.pick(&["window", "window", "window", "headless"]);
        plugin(kind, dice.pick(&["[]", r#"["com.p:mix@1"]"#]), &ports)
    }

    /// Four plugins and up to twelve windows of any module, some of it connected by hand.
    fn random_studio(dice: &mut Dice) -> Studio {
        let mut studio = Studio::default();
        studio.routing.buses = vec!["cue".parse().unwrap()];
        for index in 0..4 {
            let ports = random_plugin(dice);
            studio.read(&format!("com.p{index}.x"), ports);
        }
        let modules = [
            "com.p0.x",
            "com.p1.x",
            "com.p2.x",
            "com.p3.x",
            DECK_MODULE_ID,
            MICROPHONE_MODULE_ID,
            LOCAL_OUTPUT_MODULE_ID,
        ];
        for index in 0..dice.below(13) {
            studio.open(&format!("w{index}"), dice.pick(&modules));
        }
        studio.settle();
        for port in all_ports(&studio) {
            if dice.below(8) == 0 {
                studio.routing.manual_ports.push(port);
            }
        }
        studio.routing.edges.retain_mut(|edge| {
            edge.origin = Origin::Manual;
            studio.routing.manual_ports.contains(&edge.from)
                || studio.routing.manual_ports.contains(&edge.to)
        });
        connect_some_by_hand(&mut studio, dice);
        // What goes into a Local Output comes out of it for nobody else, so no encoder hears it.
        let windows = studio.windows.iter();
        let windows = windows.filter(|window| window.module_id != LOCAL_OUTPUT_MODULE_ID);
        let nodes = windows.map(|window| NodeId::Module(window.id.clone()));
        let nodes = nodes.chain(["bus:cue".parse().unwrap()]);
        studio.encoder_inputs = nodes.filter(|_| dice.below(8) == 0).collect();
        studio
    }

    /// As the user would in some layouts: from one window to another, or a window between the monitor
    /// and the master.
    fn connect_some_by_hand(studio: &mut Studio, dice: &mut Dice) {
        if dice.below(2) == 0 {
            return;
        }
        let mut by_hand = Vec::new();
        let mut earlier_output = "host:monitor".to_owned();
        for window in &studio.windows {
            let plugin = studio.plugins.read.get(&window.module_id);
            let ports = plugin.iter().flat_map(|plugin| &plugin.ports);
            let (outputs, inputs): (Vec<_>, Vec<_>) = ports
                .map(|port| (format!("{}#{}", window.id, port.name), port.kind))
                .partition(|(_, kind)| *kind == PortKind::Output);
            if outputs.is_empty() || inputs.is_empty() || dice.below(2) == 0 {
                continue;
            }
            let (input, output) = (&dice.pick(&inputs).0, &dice.pick(&outputs).0);
            let source = *dice.pick(&["host:monitor", &earlier_output]);
            by_hand.push((source.to_owned(), input.clone()));
            by_hand.push((output.clone(), "host:master".to_owned()));
            earlier_output.clone_from(output);
        }
        for (from, to) in by_hand {
            let before = studio.routing.clone();
            studio.take_over(&from, &to);
            // The app refuses a loop of the user too.
            if studio.routing.check().is_err() {
                studio.routing = before;
            }
        }
    }

    /// The user connected the monitor to the master over a sidechain, and in no other way.
    fn only_a_sidechain_hears_the_monitor(by_hand: &Routing) -> bool {
        let mut as_inputs = by_hand.edges.clone();
        for edge in &mut as_inputs {
            edge.target_kind = TargetKind::Input;
        }
        let [with_sidechains, without] =
            [&as_inputs, &by_hand.edges].map(|edges| edges.iter().collect::<Vec<_>>());
        monitor_leads_to_master(&with_sidechains) && !monitor_leads_to_master(&without)
    }

    fn all_ports(studio: &Studio) -> Vec<Endpoint> {
        let ports =
            studio
                .routing
                .clone()
                .settle(&studio.windows, &studio.plugins, &studio.encoder_inputs);
        ports.into_iter().map(|port| port.port).collect()
    }

    #[test]
    fn whatever_order_things_come_in_the_connections_are_the_same() {
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        let mut count = 0;
        let mut kept_off_the_master = 0;
        let mut only_listening = 0;
        for round in 0..400 {
            let mut at_once = random_studio(&mut dice);
            only_listening += usize::from(only_a_sidechain_hears_the_monitor(&at_once.routing));
            let by_hand = at_once.routing.clone();
            let ports = at_once.settle();
            count += ports
                .iter()
                .filter(|port| !port.connected_to.is_empty())
                .count();
            let reasons = ports.iter().flat_map(|port| &port.waits_for);
            kept_off_the_master += reasons
                .filter(|it| it.reason == WaitingReason::MonitorOnAir)
                .count();

            // The windows open in any order, each at its place in the layout, some that don't stay come
            // in between, and the plugins get read in any order.
            let mut one_by_one = Studio::default();
            one_by_one.routing.buses.clone_from(&by_hand.buses);
            one_by_one
                .encoder_inputs
                .clone_from(&at_once.encoder_inputs);
            let mut steps: Vec<Option<usize>> = (0..at_once.windows.len()).map(Some).collect();
            steps.extend([None; 4]);
            let mut here: Vec<bool> = vec![false; at_once.windows.len()];
            let mut plugins: Vec<_> = at_once.plugins.read.clone().into_iter().collect();
            while !steps.is_empty() {
                match steps.swap_remove(dice.below(steps.len())) {
                    Some(index) => here[index] = true,
                    None => {
                        let (module_id, ports) = plugins.swap_remove(dice.below(plugins.len()));
                        one_by_one.read(&module_id, ports);
                    }
                }
                let windows = at_once.windows.iter().zip(&here);
                let windows = windows.filter(|(_, is_here)| **is_here);
                one_by_one.windows = windows.map(|(window, _)| window.clone()).collect();
                let place = dice.below(one_by_one.windows.len() + 1);
                let mut passing = Studio::new(&[("passing", dice.pick(&["com.p0.x", "com.p1.x"]))]);
                one_by_one.windows.insert(place, passing.windows.remove(0));
                one_by_one.settle();
                one_by_one.windows.remove(place);
                one_by_one.settle();
            }
            // What the user did by hand came last here.
            one_by_one.routing.edges.extend(by_hand.edges.clone());
            one_by_one
                .routing
                .manual_ports
                .clone_from(&by_hand.manual_ports);
            let ports_one_by_one = one_by_one.settle();

            assert_eq!(one_by_one.routing, at_once.routing, "round {round}");
            assert_eq!(ports_one_by_one, ports, "round {round}");
            assert_eq!(one_by_one.settle(), ports, "round {round}");
            assert_eq!(one_by_one.routing, at_once.routing, "round {round}");
        }
        assert!(count > 1_000, "{count} ports had a connection");
        assert!(
            kept_off_the_master > 15,
            "{kept_off_the_master} ports waited"
        );
        assert!(only_listening > 10, "{only_listening} layouts by hand");
    }

    #[test]
    fn whatever_the_plugins_ask_the_modules_of_the_app_are_connected_as_without_them() {
        let mut dice = Dice(0x2545_f491_4f6c_dd1d);
        for _ in 0..400 {
            let mut studio = random_studio(&mut dice);
            studio.settle();
            let mut without = studio.clone();
            without
                .windows
                .retain(|window| window.module_id.starts_with("streamline."));
            without.plugins = Plugins::default();
            without
                .routing
                .edges
                .retain(|edge| edge.origin == Origin::Manual);
            without.settle();

            let is_of_app = |port: &Endpoint| match &port.node {
                NodeId::Module(id) => without.windows.iter().any(|window| window.id == *id),
                NodeId::Host(_) | NodeId::Utility(_) => true,
            };
            let [of_app, alone] = [&studio, &without].map(|studio| {
                let mut edges = studio.routing.edges.clone();
                edges.retain(|edge| is_of_app(&edge.from) && is_of_app(&edge.to));
                edges
            });
            assert_eq!(of_app, alone);
            let named_master = |port: &&PluginPort| {
                let connect = port.connect.as_ref();
                connect.is_some_and(|it| serde_json::to_string(it).unwrap().contains("host:master"))
            };
            for edge in &studio.routing.edges {
                if edge.origin == Origin::Auto
                    && name(&edge.to) == "host:master"
                    && !is_of_app(&edge.from)
                {
                    let ports = studio
                        .plugins
                        .read
                        .values()
                        .flat_map(|plugin| &plugin.ports);
                    let mut own = ports.filter(|port| port.name == edge.from.port);
                    assert!(own.any(|port| named_master(&port)), "{edge:?}");
                }
            }
        }
    }
}
