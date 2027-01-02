//! What the engine plays: the players, the nodes between them and the buses, and what connects
//! them. It goes by the routing of the layout, and builds the graphs for it, off the real-time
//! threads.
//!
//! No connection comes or goes with a click. What goes is still in a first graph, in which it fades
//! out while what comes fades in. The next graph is without it.

use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::buses::{Buses, MAX_NAMED_BUSES};
use streamline_audio::ducker;
use streamline_audio::fade::FadeHandle;
use streamline_audio::graph::{self, Graph, GraphBuilder};
use streamline_audio::tap::TapHandle;
use streamline_core::routing::{Edge, HostNode, NodeId, OUT, Routing, TargetKind, find_loop};

use crate::audio::EnginePlayer;
use crate::utility_nodes::UtilityControl;

/// How long what leaves gets to go silent. That takes two blocks, unless the engine stalls. Some
/// devices ask for sound less often than every 100 ms, and a stalled one gives way to the timer
/// only after the clock's watchdog.
const CLOSE_LIMIT: Duration = Duration::from_millis(300);

pub(crate) struct Wiring {
    buses: Buses,
    /// By the id that the routing has for each.
    utilities: Vec<(String, UtilityControl)>,
    players: Vec<EnginePlayer>,
    connections: Vec<Connection>,
    taps: Vec<(u64, TapHandle)>,
}

/// A connection of which both ends are there.
struct Connection {
    edge: Edge,
    fade: FadeHandle,
    fades_out: bool,
}

/// What to play from now on.
struct Wanted<'a> {
    players: &'a [EnginePlayer],
    routing: &'a Routing,
    /// The connections that can be played. Those of a module that isn't running are silent, and so
    /// are those of a port that the engine doesn't know.
    edges: Vec<&'a Edge>,
    /// The nodes that are here as another kind of node. They leave before the new ones come.
    replaced: Vec<NodeId>,
}

impl<'a> Wanted<'a> {
    fn new(players: &'a [EnginePlayer], routing: &'a Routing, replaced: Vec<NodeId>) -> Self {
        let plays = |edge: &Edge| players.iter().any(|player| player.is_start_of(edge));
        let edges = routing.edges.iter().filter(|edge| {
            routing.input_kind(&edge.to) == Some(edge.target_kind)
                && (routing.has_output(&edge.from) || plays(edge))
        });
        Self {
            players,
            routing,
            edges: edges.collect(),
            replaced,
        }
    }

    fn has_player(&self, player: &EnginePlayer) -> bool {
        self.players.iter().any(|wanted| wanted.node == player.node)
    }

    fn keeps_utility(&self, id: &str) -> bool {
        self.keeps(&NodeId::Utility(id.to_owned()))
    }

    /// Whether a node of the app stays.
    fn keeps(&self, node: &NodeId) -> bool {
        self.routing.has_node(node) && !self.replaced.contains(node)
    }

    fn has_connection(&self, connection: &Connection) -> bool {
        let edge = &connection.edge;
        self.edges.iter().any(|it| connection.joins_as(it))
            && !self.replaced.contains(&edge.from.node)
            && !self.replaced.contains(&edge.to.node)
    }
}

impl EnginePlayer {
    fn is_start_of(&self, edge: &Edge) -> bool {
        edge.from.port == OUT
            && matches!(&edge.from.node, NodeId::Module(window) if *window == self.instance)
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
            connections: Vec::new(),
            taps: Vec::new(),
        }
    }

    pub(crate) fn has_player(&self, player: &EnginePlayer) -> bool {
        self.players.iter().any(|kept| kept.node == player.node)
    }

    /// Plays these players and no others, each once in the list, connected as `routing` says. What
    /// stays plays on, and a player that left never plays again. `send` gets the graphs for it, in
    /// this order, and none when nothing changes. It blocks until what leaves is silent, for
    /// `CLOSE_LIMIT` at most.
    ///
    /// The routing has to be one that passes its own check, as those of the layouts do.
    pub(crate) fn change(
        &mut self,
        players: &[EnginePlayer],
        routing: &Routing,
        next_stable_id: impl Fn() -> u32,
        mut send: impl FnMut(Graph),
    ) {
        let replaced = self.set_params(routing);
        let wanted = Wanted::new(players, routing, replaced);
        let has_to_lose = self.has_to_lose(&wanted);
        let is_at_once = !has_to_lose || self.fits_next_to(&wanted);
        let is_added = is_at_once && self.add(&wanted, &next_stable_id);
        if has_to_lose {
            self.silence_what_leaves(&wanted, &mut send);
            self.remove_what_leaves(&wanted);
        }
        if !is_at_once {
            self.add(&wanted, &next_stable_id);
        }
        if is_added || has_to_lose {
            send(self.graph());
        }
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
        wanted.replaced.is_empty()
            && named.len() + new_buses.count() <= MAX_NAMED_BUSES
            && find_loop(edges.chain(wanted.edges.iter().copied())).is_none()
    }

    /// Adds what is wanted and isn't here yet. False when everything was.
    fn add(&mut self, wanted: &Wanted<'_>, next_stable_id: impl Fn() -> u32) -> bool {
        let mut added = false;
        let new_edges: Vec<&Edge> = wanted
            .edges
            .iter()
            .copied()
            .filter(|edge| !self.connections.iter().any(|it| it.joins_as(edge)))
            .collect();
        for edge in new_edges {
            // What comes out of a new node fades in, so what goes into it doesn't have to.
            let fade = if self.has_node(&edge.to.node) {
                FadeHandle::silent()
            } else {
                FadeHandle::full()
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
        added
    }

    fn has_node(&self, node: &NodeId) -> bool {
        match node {
            NodeId::Host(HostNode::Bus(name)) => self.buses.named().contains(name),
            NodeId::Host(HostNode::Master | HostNode::Monitor) => true,
            NodeId::Utility(id) => self.utilities.iter().any(|(other, _)| other == id),
            NodeId::Module(_) => false,
        }
    }

    /// Fades out what isn't wanted any more, and waits for it.
    fn silence_what_leaves(&mut self, wanted: &Wanted<'_>, send: &mut impl FnMut(Graph)) {
        let players = self.players.iter();
        let leaving: Vec<EnginePlayer> = players
            .filter(|player| !wanted.has_player(player))
            .cloned()
            .collect();
        for left in &leaving {
            left.player.close();
        }
        for connection in &mut self.connections {
            let edge = &connection.edge;
            // A player that leaves goes silent by itself. What goes into a node that leaves stays,
            // as what comes out of that node fades out.
            connection.fades_out = !wanted.has_connection(connection)
                && wanted.keeps(&edge.to.node)
                && !leaving.iter().any(|player| player.is_start_of(edge));
        }
        let graph = self.graph();
        let fades = graph.fades();
        send(graph);
        let deadline = Instant::now() + CLOSE_LIMIT;
        let is_silent = || fades.are_over() && leaving.iter().all(|left| left.player.is_closed());
        while !is_silent() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn remove_what_leaves(&mut self, wanted: &Wanted<'_>) {
        self.connections.retain(|it| wanted.has_connection(it));
        self.players.retain(|it| wanted.has_player(it));
        self.utilities.retain(|(id, _)| wanted.keeps_utility(id));
        for name in self.buses.named().to_vec() {
            if !wanted.routing.buses.contains(&name) {
                self.buses.remove(&name);
            }
        }
    }

    /// A tap on the master, which the encoders read.
    pub(crate) fn add_tap(&mut self, tap_id: u64, tap: TapHandle) {
        self.taps.push((tap_id, tap));
    }

    pub(crate) fn remove_tap(&mut self, tap_id: u64) {
        self.taps.retain(|(id, _)| *id != tap_id);
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn tap_ids(&self) -> Vec<u64> {
        self.taps.iter().map(|(tap_id, _)| *tap_id).collect()
    }

    pub(crate) fn graph(&self) -> Graph {
        let mut builder = GraphBuilder::new();
        let buses = self.buses.add_to(&mut builder);
        let players: Vec<graph::NodeId> = self
            .players
            .iter()
            .map(|player| builder.add_metered(player.node, player.player.node()))
            .collect();
        let utilities: Vec<graph::NodeId> = self
            .utilities
            .iter()
            .map(|(_, control)| control.add_to(&mut builder))
            .collect();
        let utility = |id: &str| {
            let index = self.utilities.iter().position(|(other, _)| other == id)?;
            Some(utilities[index])
        };
        for connection in &self.connections {
            let edge = &connection.edge;
            let from = match &edge.from.node {
                NodeId::Host(node) => buses.output(node),
                NodeId::Utility(id) => utility(id),
                NodeId::Module(_) => {
                    let index = self.players.iter().position(|it| it.is_start_of(edge));
                    index.map(|index| players[index])
                }
            };
            let to = match &edge.to.node {
                NodeId::Host(node) => buses.input(node),
                NodeId::Utility(id) => utility(id),
                NodeId::Module(_) => None,
            };
            let (from, to) = from.zip(to).expect("both ends of a connection are there");
            let edge = match edge.target_kind {
                TargetKind::Input => builder.connect(from, to),
                TargetKind::Sidechain => builder.connect_sidechain(from, to, ducker::SIDECHAIN),
            };
            if connection.fades_out {
                builder.fade_out(edge, &connection.fade);
            } else {
                builder.fade_in(edge, &connection.fade);
            }
        }
        for (_, tap) in &self.taps {
            builder.tap(buses.master.output, tap);
        }
        builder
            .compile(buses.master.output)
            .expect("the routing has no loop, and every tap and every node is there once")
    }
}
