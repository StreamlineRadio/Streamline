//! What a change of the routing does to the sound, rendered block by block on the test thread.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{mem, thread};

use streamline_audio::buses::{Buses, MAX_NAMED_BUSES};
use streamline_audio::graph::{Graph, GraphBuilder, Node};
use streamline_audio::limiter::LOOKAHEAD_FRAMES;
use streamline_audio::master::MasterHandle;
use streamline_audio::player::PlayerHandle;
use streamline_audio::scheduler::{Timeline, timeline};
use streamline_audio::tap::{TapReader, tap_ring};
use streamline_audio::xruns::XrunCounters;
use streamline_audio::{BLOCK_FRAMES, Block, SAMPLE_RATE, SILENCE};
use streamline_core::autoconnect::{PluginPort, PluginPorts, Plugins};
use streamline_core::layouts::{DECK_MODULE_ID, LOCAL_OUTPUT_MODULE_ID, MICROPHONE_MODULE_ID};
use streamline_core::routing::{
    Edge, Endpoint, IN, OUT, Origin, Routing, SELF_MONITOR, SIDECHAIN, TargetKind, UtilityNode,
    UtilityParams,
};
use streamline_media::{Deck, DeckEvent, ReadGate};
use streamline_plugin_api::{Connect, PortKind};
use tokio::sync::watch;

use crate::audio::EnginePlayer;
use crate::audio::tests::song;
use crate::microphone::EngineMicrophone;
use crate::test_host::{deck_routing, default_routing, routing_with};
use crate::wiring::{Heard, PlayingDevice, PlayingWindow, Wiring};

const FADE_FRAMES: usize = SAMPLE_RATE as usize / 100;
/// The blocks that play between two changes: more than a fade takes.
const BLOCKS: usize = 4;
/// What the songs here play all the time, on both channels.
const LEVEL: f32 = 0.25;

/// A Local Output. It plays the monitor when the routing of a test has no Local Output.
const SPEAKERS: &str = "speakers";

struct Studio {
    directory: tempfile::TempDir,
    wiring: Wiring,
    next_id: Cell<u32>,
    playback: Playback,
    microphones: Vec<Arc<EngineMicrophone>>,
}

/// What the engine does with the graphs of the wiring. Each plays `BLOCKS` blocks as soon as it is
/// there.
struct Playback {
    timeline: Timeline,
    current: Graph,
    graphs: usize,
    /// What the encoders get.
    stream: Vec<Block>,
    /// What the device with sink 0 plays, where `SPEAKERS` is, and the one with sink 1.
    outputs: Vec<Block>,
    phones: Vec<Block>,
}

/// What a microphone records here: `LEVEL`, all the time.
struct Voice;

impl Node for Voice {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        *output = [[LEVEL; BLOCK_FRAMES]; 2];
    }
}

struct TestDeck {
    _deck: Deck,
    player: EnginePlayer,
}

impl TestDeck {
    fn play(&self) {
        self.player.player.play();
    }

    /// Goes along to the layout that has it in `window`.
    fn go_to(&mut self, window: &str) {
        let left = self.player.instance.clone();
        self.player.go_to(window, vec![left]);
    }
}

fn new_timeline() -> Timeline {
    timeline(&XrunCounters::default()).1
}

fn buses() -> Buses {
    Buses::new(MasterHandle::default())
}

/// What the sink plays of the last block.
fn heard_on(graph: &mut Graph, sink: usize) -> Block {
    let mut heard = SILENCE;
    graph.mix_for(sink, &mut heard);
    heard
}

impl Playback {
    fn start_over(&mut self) {
        self.stream.clear();
        self.outputs.clear();
        self.phones.clear();
        self.graphs = 0;
    }

    fn take(&mut self, graph: Graph) {
        self.current = graph;
        self.graphs += 1;
        self.play();
    }

    fn play(&mut self) {
        for _ in 0..BLOCKS {
            self.play_block();
        }
    }

    fn play_block(&mut self) {
        self.timeline.render(&mut self.current);
        self.stream.push(*self.current.output());
        self.outputs.push(heard_on(&mut self.current, 0));
        self.phones.push(heard_on(&mut self.current, 1));
    }
}

impl Studio {
    fn new() -> Self {
        let mut wiring = Wiring::new(buses());
        let mut studio = Self {
            directory: tempfile::tempdir().unwrap(),
            next_id: Cell::new(100),
            microphones: Vec::new(),
            playback: Playback {
                timeline: new_timeline(),
                current: wiring.graph(),
                graphs: 0,
                stream: Vec::new(),
                outputs: Vec::new(),
                phones: Vec::new(),
            },
            wiring,
        };
        studio.set_devices(vec![device(0, &[(SPEAKERS, 1.0)])]);
        studio.change(&[], &Routing::default());
        studio
    }

    fn constant_song(&self) -> PathBuf {
        let sample = (LEVEL * 32_768.0) as i16;
        song(self.directory.path(), "constant.wav", |_| [sample; 2])
    }

    /// A deck with a song in it that doesn't play yet.
    fn deck(&self, window: &str, song: &PathBuf) -> TestDeck {
        let (deck, output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        let node = self.next_id.replace(self.next_id.get() + 1);
        let player = EnginePlayer {
            node,
            instance: window.to_owned(),
            other_windows: Vec::new(),
            player: Arc::new(PlayerHandle::new(output)),
        };
        let mut builder = GraphBuilder::new();
        let source = builder.add(player.player.node());
        let mut loading = builder.compile(source).unwrap();
        deck.load(song);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            loading.render();
            if let Ok(event) = deck.events().try_recv() {
                assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");
                break;
            }
            assert!(Instant::now() < deadline, "the song never loads");
            thread::sleep(Duration::from_millis(1));
        }
        TestDeck {
            _deck: deck,
            player,
        }
    }

    fn microphone(&self, window: &str) -> Arc<EngineMicrophone> {
        let meter = self.next_id.replace(self.next_id.get() + 1);
        let add_input = Box::new(|builder: &mut GraphBuilder| builder.add(Voice));
        Arc::new(EngineMicrophone::new(window.to_owned(), meter, add_input))
    }

    fn playing_deck(&self, window: &str) -> TestDeck {
        let deck = self.deck(window, &self.constant_song());
        deck.play();
        deck
    }

    /// Plays these decks as `routing` says. The recordings start over, so they have what the change
    /// did.
    fn change(&mut self, decks: &[&TestDeck], routing: &Routing) {
        self.change_while(decks, routing, |_, _| {});
    }

    /// `meanwhile` comes in between, once what leaves has faded out.
    fn change_while(
        &mut self,
        decks: &[&TestDeck],
        routing: &Routing,
        meanwhile: impl FnOnce(&mut Wiring, &mut Playback),
    ) {
        let players: Vec<EnginePlayer> = decks.iter().map(|deck| deck.player.clone()).collect();
        self.playback.start_over();
        let mut routing = routing.clone();
        if routing.module_inputs().is_empty() {
            routing.edges.push(edge("host:monitor", SPEAKERS));
        }
        assert_eq!(routing.check(), Ok(()));
        let Self {
            wiring,
            playback,
            microphones,
            ..
        } = self;
        let next_id = || self.next_id.replace(self.next_id.get() + 1);
        let change = wiring.change(&players, microphones, &routing, next_id, |graph| {
            playback.take(graph)
        });
        if let Some(change) = change {
            meanwhile(wiring, playback);
            let is_over = wiring.finish(&change, next_id, |graph| playback.take(graph));
            assert!(is_over, "what leaves isn't silent yet");
        }
        playback.play();
    }

    /// Plays the Local Outputs on these devices. The recordings start over.
    fn set_devices(&mut self, devices: Vec<PlayingDevice>) {
        self.playback.start_over();
        self.go_on_with(devices);
    }

    /// The same, and the recordings go on. Returns whether there is a delay to leave out later.
    fn go_on_with(&mut self, devices: Vec<PlayingDevice>) -> bool {
        let wants_more = self
            .wiring
            .set_devices(devices, |graph| self.playback.take(graph));
        self.playback.play();
        wants_more
    }

    /// The same for a single block, as when changes come faster than they fade.
    fn next_block_with(&mut self, devices: Vec<PlayingDevice>) {
        let playback = &mut self.playback;
        self.wiring
            .set_devices(devices, |graph| playback.current = graph);
        playback.play_block();
    }

    /// Plays on. The recordings start over.
    fn listen(&mut self) {
        self.playback.start_over();
        self.playback.play();
    }
}

/// An open device with these Local Outputs on it, each at its volume.
fn device(sink: usize, windows: &[(&str, f32)]) -> PlayingDevice {
    let windows = windows.iter();
    let windows: Vec<_> = windows.map(|(id, volume)| (*id, *volume, 0)).collect();
    delayed(sink, &windows)
}

/// The same, each at its volume and with its delay in milliseconds.
fn delayed(sink: usize, windows: &[(&str, f32, u64)]) -> PlayingDevice {
    let windows = windows.iter().map(|(id, volume, delay_ms)| PlayingWindow {
        id: (*id).to_owned(),
        volume: *volume,
        delay: Duration::from_millis(*delay_ms),
    });
    PlayingDevice {
        sink,
        windows: windows.collect(),
    }
}

/// A connection by hand to the ordinary input of `to`.
fn edge(from: &str, to: &str) -> Edge {
    Edge {
        from: Endpoint::new(from.parse().unwrap(), OUT),
        to: Endpoint::new(to.parse().unwrap(), IN),
        origin: Origin::Manual,
        target_kind: TargetKind::Input,
    }
}

/// A connection by hand to the sidechain of `to`.
fn sidechain(from: &str, to: &str) -> Edge {
    let mut edge = edge(from, to);
    edge.to.port = SIDECHAIN.to_owned();
    edge.target_kind = TargetKind::Sidechain;
    edge
}

fn routing(nodes: Vec<UtilityNode>, edges: &[(&str, &str)]) -> Routing {
    Routing {
        nodes,
        edges: edges.iter().map(|(from, to)| edge(from, to)).collect(),
        ..Routing::default()
    }
}

fn gain(id: &str, gain_db: Option<f32>) -> UtilityNode {
    UtilityNode {
        id: id.to_owned(),
        params: UtilityParams::Gain { gain_db },
    }
}

/// It goes 20 dB down in 5 ms.
fn ducker(id: &str) -> UtilityNode {
    UtilityNode {
        id: id.to_owned(),
        params: UtilityParams::Ducker {
            threshold_db: -40.0,
            depth_db: -20.0,
            attack_ms: 5.0,
            hold_ms: 300.0,
            release_ms: 500.0,
        },
    }
}

fn samples(blocks: &[Block], channel: usize) -> Vec<f32> {
    blocks.iter().flat_map(|block| block[channel]).collect()
}

/// Checks that both channels go in a straight line over 10 ms, and stay at `end`. The limiter of
/// the bus is `LOOKAHEAD_FRAMES` late.
#[track_caller]
fn assert_fades(blocks: &[Block], start: f32, end: f32) {
    for channel in 0..2 {
        for (frame, sample) in samples(blocks, channel).into_iter().enumerate() {
            let faded = (frame + 1).saturating_sub(LOOKAHEAD_FRAMES);
            let progress = (faded as f32 / FADE_FRAMES as f32).min(1.0);
            let expected = start + (end - start) * progress;
            assert!(
                (sample - expected).abs() < 1e-6,
                "channel {channel}, frame {frame}: {sample} is not {expected}"
            );
        }
    }
}

/// Checks that the sound was `level` in every frame.
#[track_caller]
fn assert_stays(blocks: &[Block], level: f32) {
    assert!(blocks.len() >= BLOCKS);
    assert_fades(blocks, level, level);
}

/// Like `assert_fades`, for a gain after the limiter.
#[track_caller]
fn assert_ramps(blocks: &[Block], start: f32, end: f32) {
    for (frame, sample) in samples(blocks, 0).into_iter().enumerate() {
        let progress = ((frame + 1) as f32 / FADE_FRAMES as f32).min(1.0);
        let expected = start + (end - start) * progress;
        assert!((sample - expected).abs() < 1e-6, "frame {frame}: {sample}");
    }
}

/// The steepest step between two frames.
fn steepest(blocks: &[Block]) -> f32 {
    let left = samples(blocks, 0);
    left.windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_layout_sounds_as_in_the_graph_that_was_in_the_code() {
    let mut studio = Studio::new();
    studio.set_devices(vec![
        device(0, &[(SPEAKERS, 0.3), ("booth", 0.45)]),
        device(1, &[("phones", 1.0)]),
    ]);
    // Loud enough together for the limiter.
    let songs = [(7_u32, 30_000_i32), (11, 25_000)].map(|(step, loudest)| {
        song(studio.directory.path(), &format!("{step}.wav"), |frame| {
            let saw = |step: u32| ((frame * step % 1000) as i32 * 2 - 999) * loudest / 1000;
            [saw(step) as i16, saw(step + 2) as i16]
        })
    });
    let decks = |studio: &Studio| {
        [("a", &songs[0]), ("b", &songs[1])].map(|(id, song)| studio.deck(id, song))
    };
    let [a, b] = decks(&studio);
    let decks_and_outputs = [
        ("a", DECK_MODULE_ID),
        (SPEAKERS, LOCAL_OUTPUT_MODULE_ID),
        ("booth", LOCAL_OUTPUT_MODULE_ID),
        ("b", DECK_MODULE_ID),
        ("phones", LOCAL_OUTPUT_MODULE_ID),
    ];
    studio.change(&[&a, &b], &default_routing(decks_and_outputs));
    let silent_blocks = studio.playback.stream.len();
    for deck in [&a, &b] {
        deck.play();
    }
    for _ in 0..5 {
        studio.playback.play();
    }

    let mut builder = GraphBuilder::new();
    let nodes = buses().add_to(&mut builder);
    let before = decks(&studio);
    for deck in &before {
        let source = builder.add(deck.player.player.node());
        builder.connect(source, nodes.master.input);
        builder.connect(source, nodes.monitor.input);
    }
    let (tap, mut monitor) = tap_ring(5 * BLOCKS);
    builder.tap(nodes.monitor.output, &tap);
    let mut graph = builder.compile(nodes.master.output).unwrap();
    let (mut timeline, mut stream) = (new_timeline(), Vec::new());
    for deck in &before {
        deck.play();
    }
    for _ in 0..5 * BLOCKS {
        timeline.render(&mut graph);
        stream.push(*graph.output());
    }
    let monitor: Vec<Block> = std::iter::from_fn(|| monitor.pop()).collect();
    // Every device played the monitor at the sum of the volumes on it.
    let volume = 0.3_f32 + 0.45;
    let outputs: Vec<Block> = monitor
        .iter()
        .map(|block| block.map(|channel| channel.map(|sample| sample * volume)))
        .collect();

    let loudest = samples(&stream, 0).into_iter().fold(0.0, f32::max);
    assert!((0.8..1.0).contains(&loudest), "{loudest}");
    assert!(
        studio.playback.stream[..silent_blocks]
            .iter()
            .all(|it| *it == SILENCE)
    );
    assert!(studio.playback.stream[silent_blocks..] == stream);
    assert!(studio.playback.outputs[silent_blocks..] == outputs);
    assert!(studio.playback.phones[silent_blocks..] == monitor);
}

#[test]
fn a_connection_that_goes_fades_out_and_the_sound_on_the_other_one_changes_no_bit() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    studio.change(&[&deck], &deck_routing(["a"]));
    assert_eq!(studio.playback.graphs, 1);
    assert_fades(&studio.playback.stream, 0.0, LEVEL);
    assert_fades(&studio.playback.outputs, 0.0, LEVEL);

    studio.change(&[&deck], &routing(vec![], &[("a", "host:monitor")]));

    assert_eq!(studio.playback.graphs, 2);
    assert_fades(&studio.playback.stream, LEVEL, 0.0);
    assert_eq!(studio.playback.stream.last(), Some(&SILENCE));
    let outputs = samples(&studio.playback.outputs, 0);
    assert!(outputs.iter().all(|sample| *sample == LEVEL));

    studio.change(&[&deck], &deck_routing(["a"]));

    assert_eq!(studio.playback.graphs, 1);
    assert_fades(&studio.playback.stream, 0.0, LEVEL);
}

#[test]
fn an_encoder_gets_what_is_on_the_master_and_not_what_is_on_the_monitor() {
    let mut studio = Studio::new();
    let mut encoder = studio.encoder(1, "host:master");
    let deck = studio.playing_deck("a");

    studio.change(&[&deck], &routing(vec![], &[("a", "host:monitor")]));
    let heard_alone = encoder.blocks();
    assert_eq!(heard_alone.len(), 2 * BLOCKS);
    assert!(heard_alone.iter().all(|block| *block == SILENCE));
    assert_eq!(
        studio.playback.outputs.last(),
        Some(&[[LEVEL; BLOCK_FRAMES]; 2])
    );

    studio.change(&[&deck], &routing(vec![], &[("a", "host:master")]));
    encoder.blocks();
    studio.playback.play();
    assert!(
        encoder
            .blocks()
            .iter()
            .all(|block| *block == [[LEVEL; BLOCK_FRAMES]; 2])
    );
    assert_eq!(studio.playback.outputs.last(), Some(&SILENCE));
}

#[test]
fn a_node_that_comes_into_a_connection_or_leaves_it_leaves_the_sound_as_loud_all_the_time() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let without = routing(vec![], &[("a", "host:master")]);
    let with = routing(
        vec![gain("quiet", Some(0.0))],
        &[("a", "node:quiet"), ("node:quiet", "host:master")],
    );
    studio.change(&[&deck], &without);

    studio.change(&[&deck], &with);
    assert_eq!(studio.playback.graphs, 2);
    assert_stays(&studio.playback.stream, LEVEL);

    studio.change(&[&deck], &without);
    assert_eq!(studio.playback.graphs, 2);
    assert_stays(&studio.playback.stream, LEVEL);
}

#[test]
fn a_node_goes_to_its_new_params_with_a_ramp_and_without_a_new_graph() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let at = |gain_db| {
        routing(
            vec![gain("quiet", gain_db)],
            &[("a", "node:quiet"), ("node:quiet", "host:master")],
        )
    };
    studio.change(&[&deck], &at(Some(0.0)));

    studio.change(&[&deck], &at(None));

    assert_eq!(studio.playback.graphs, 0);
    assert_fades(&studio.playback.stream, LEVEL, 0.0);
}

#[test]
fn a_node_that_becomes_another_kind_of_node_fades_out_and_in_again() {
    let mut studio = Studio::new();
    let [song, voice] = ["song", "voice"].map(|window| studio.playing_deck(window));
    let edges = [("song", "node:x"), ("node:x", "host:master")];
    let mut ducked = routing(vec![ducker("x")], &edges);
    ducked.edges.push(sidechain("voice", "node:x"));
    studio.change(&[&song, &voice], &ducked);
    studio.playback.play();

    let as_gain = routing(vec![gain("x", Some(0.0))], &edges);
    studio.change(&[&song, &voice], &as_gain);

    assert_eq!(studio.playback.graphs, 2);
    assert_eq!(studio.playback.stream[BLOCKS - 1], SILENCE);
    assert_fades(&studio.playback.stream[BLOCKS..], 0.0, LEVEL);
}

#[test]
fn a_node_that_comes_back_starts_at_its_own_gain_and_not_at_that_of_before() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let through = |gain_db| {
        routing(
            vec![gain("quiet", gain_db)],
            &[("a", "node:quiet"), ("node:quiet", "host:master")],
        )
    };
    studio.change(&[&deck], &through(Some(0.0)));
    studio.change(&[&deck], &Routing::default());
    assert_eq!(studio.playback.stream.last(), Some(&SILENCE));

    studio.change(&[&deck], &through(None));

    assert!(studio.playback.stream.iter().all(|block| *block == SILENCE));
}

#[test]
fn the_same_routing_again_makes_no_graph() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let mut same = routing(
        vec![gain("quiet", Some(-6.0))],
        &[("a", "node:quiet"), ("node:quiet", "bus:cue")],
    );
    same.buses.push("cue".parse().unwrap());
    studio.change(&[&deck], &same);
    assert_eq!(studio.playback.graphs, 1);

    studio.change(&[&deck], &same.clone());

    assert_eq!(studio.playback.graphs, 0);
}

/// The app doesn't play the ports of a plugin yet, so the sound of the others may not notice it.
#[test]
fn what_the_app_connects_for_a_plugin_makes_no_graph() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    const EFFECT: &str = "com.alice.effect";
    let port = |name: &str, kind, target: &str| PluginPort {
        name: name.to_owned(),
        kind,
        connect: Some(Connect::All(vec![target.parse().unwrap()])),
    };
    let ports = vec![
        port("in", PortKind::Input, "streamline.deck"),
        port("out", PortKind::Output, EFFECT),
    ];
    let effect = PluginPorts {
        has_window: true,
        implements: Vec::new(),
        ports,
    };
    let plugins = Plugins {
        read: [(EFFECT.to_owned(), effect)].into(),
        ..Plugins::default()
    };
    let deck_window = ("a", DECK_MODULE_ID);
    let [first, second] = ["first", "second"].map(|id| (id, EFFECT));
    let mut before = Routing::default();
    for (index, windows) in [
        vec![deck_window],
        vec![first, deck_window],
        vec![second, first, deck_window],
        vec![second, deck_window],
        vec![deck_window],
    ]
    .into_iter()
    .enumerate()
    {
        let now = routing_with(&plugins, windows);
        assert_ne!(now, before);
        before.clone_from(&now);

        studio.change(&[&deck], &now);

        assert_eq!(studio.playback.graphs, usize::from(index == 0));
    }
}

#[test]
fn nodes_that_change_places_go_silent_in_between_and_make_no_loop() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let in_order = |first: &str, second: &str| {
        let nodes = vec![gain("x", Some(0.0)), gain("y", Some(0.0))];
        let edges = [("a", first), (first, second), (second, "host:master")];
        routing(nodes, &edges)
    };
    studio.change(&[&deck], &in_order("node:x", "node:y"));

    studio.change(&[&deck], &in_order("node:y", "node:x"));

    assert_eq!(studio.playback.graphs, 2);
    let stream = samples(&studio.playback.stream, 0);
    assert!(stream[BLOCKS * BLOCK_FRAMES - 1].abs() < 1e-6);
    assert_eq!(stream.last(), Some(&LEVEL));
    let steepest = steepest(&studio.playback.stream);
    // Three connections in a row fade at once.
    assert!(steepest <= 3.0 * LEVEL / FADE_FRAMES as f32, "{steepest}");
}

#[test]
fn the_connections_of_a_module_that_is_not_there_are_silent_until_it_is() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let mut everything = routing(
        vec![],
        &[
            ("a", "host:master"),
            ("com.alice.mic", "host:master"),
            ("b", "host:monitor"),
            ("a", "com.alice.mixer"),
        ],
    );
    everything.edges[3].to.port = "voice".to_owned();

    studio.change(&[&deck], &everything);
    assert_fades(&studio.playback.stream, 0.0, LEVEL);
    assert!(
        studio
            .playback
            .outputs
            .iter()
            .all(|block| *block == SILENCE)
    );

    let other = studio.playing_deck("b");
    studio.change(&[&deck, &other], &everything);
    assert_stays(&studio.playback.stream, LEVEL);
    assert_fades(&studio.playback.outputs, 0.0, LEVEL);

    // It is off, crashed or its deck failed: the window is still in the layout.
    studio.change(&[&deck], &everything);
    assert_stays(&studio.playback.stream, LEVEL);
    assert_eq!(studio.playback.outputs.last(), Some(&SILENCE));
    assert!(other.player.player.is_closed());
}

#[test]
fn another_layout_takes_over_without_a_click_and_the_deck_that_left_never_plays_again() {
    let mut studio = Studio::new();
    let old = studio.playing_deck("a");
    let mut cue = routing(vec![], &[("a", "bus:old"), ("bus:old", "host:master")]);
    cue.buses.push("old".parse().unwrap());
    studio.change(&[&old], &cue);
    let new = studio.playing_deck("b");

    studio.change(&[&new], &deck_routing(["b"]));

    assert_eq!(studio.playback.graphs, 2);
    // A deck that stops takes 5 ms.
    let steepest = steepest(&studio.playback.stream);
    assert!(steepest <= 1.5 * LEVEL / 240.0, "{steepest}");
    assert_eq!(
        studio.playback.stream.last(),
        Some(&[[LEVEL; BLOCK_FRAMES]; 2])
    );
    assert_eq!(
        studio.playback.outputs.last(),
        Some(&[[LEVEL; BLOCK_FRAMES]; 2])
    );
    assert!(old.player.player.is_closed());
}

#[test]
fn a_layout_can_have_all_its_buses_right_after_one_that_had_them_too() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let with_buses = |prefix: &str| {
        let names: Vec<String> = (1..=MAX_NAMED_BUSES)
            .map(|number| format!("{prefix}-{number}"))
            .collect();
        let bus = format!("bus:{}", names[0]);
        let mut routing = routing(vec![], &[("a", &bus), (&bus, "host:master")]);
        routing.buses = names.iter().map(|name| name.parse().unwrap()).collect();
        routing
    };
    studio.change(&[&deck], &with_buses("first"));
    assert_eq!(
        studio.playback.stream.last(),
        Some(&[[LEVEL; BLOCK_FRAMES]; 2])
    );

    studio.change(&[&deck], &with_buses("second"));

    assert_eq!(studio.playback.graphs, 2);
    assert_eq!(studio.playback.stream[BLOCKS - 1], SILENCE);
    assert_eq!(
        studio.playback.stream.last(),
        Some(&[[LEVEL; BLOCK_FRAMES]; 2])
    );
}

#[test]
fn a_ducker_from_the_routing_listens_to_its_sidechain_and_lets_nothing_of_it_through() {
    let mut studio = Studio::new();
    let [song, voice] = ["song", "voice"].map(|window| studio.playing_deck(window));
    let mut ducked = routing(
        vec![ducker("duck")],
        &[("song", "node:duck"), ("node:duck", "host:master")],
    );
    studio.change(&[&song, &voice], &ducked);
    assert_eq!(
        studio.playback.stream.last(),
        Some(&[[LEVEL; BLOCK_FRAMES]; 2])
    );

    ducked.edges.push(sidechain("voice", "node:duck"));
    studio.change(&[&song, &voice], &ducked);
    for _ in 0..5 {
        studio.playback.play();
    }

    let level = studio.playback.stream.last().unwrap()[0][BLOCK_FRAMES - 1];
    assert!((level - LEVEL / 10.0).abs() < 1e-3, "{level}");
}

#[test]
fn a_deck_without_a_connection_plays_on_and_is_silent() {
    let mut studio = Studio::new();
    let counting = song(studio.directory.path(), "counting.wav", |frame| {
        [(frame % 16_384 + 1) as i16; 2]
    });
    let deck = studio.deck("a", &counting);
    deck.play();
    let mut blocks = 0;

    studio.change(&[&deck], &deck_routing(["a"]));
    blocks += studio.playback.stream.len();
    studio.change(&[&deck], &Routing::default());
    blocks += studio.playback.stream.len();
    assert_eq!(studio.playback.stream.last(), Some(&SILENCE));
    studio.change(&[&deck], &deck_routing(["a"]));
    blocks += studio.playback.stream.len();

    let last_sample = studio.playback.stream.last().unwrap()[0][BLOCK_FRAMES - 1];
    let last_frame = blocks * BLOCK_FRAMES - LOOKAHEAD_FRAMES;
    assert_eq!(last_sample * 32_768.0, last_frame as f32);
}

/// The deck `a` on the stream and the monitor, `b` on the bus `cue`, and these connections.
fn with_a_cue(edges: &[(&str, &str)]) -> Routing {
    let decks = [
        ("a", "host:master"),
        ("a", "host:monitor"),
        ("b", "bus:cue"),
    ];
    Routing {
        buses: vec!["cue".parse().unwrap()],
        manual_ports: [SPEAKERS, "phones"]
            .map(|window| Endpoint::new(window.parse().unwrap(), IN))
            .to_vec(),
        ..routing(vec![], &[&decks, edges].concat())
    }
}

#[test]
fn a_local_output_plays_what_the_user_connected_to_it_and_nothing_else() {
    let mut studio = Studio::new();
    let decks = [studio.playing_deck("a"), studio.playing_deck("b")];
    let decks = [&decks[0], &decks[1]];
    studio.set_devices(vec![
        device(0, &[(SPEAKERS, 1.0)]),
        device(1, &[("phones", 0.5)]),
    ]);

    studio.change(
        &decks,
        &with_a_cue(&[("host:monitor", SPEAKERS), ("bus:cue", "phones")]),
    );
    studio.listen();
    assert_stays(&studio.playback.stream, LEVEL);
    assert_stays(&studio.playback.outputs, LEVEL);
    assert_stays(&studio.playback.phones, 0.5 * LEVEL);

    // All that goes into one is added up, also what comes straight from a deck.
    let all = [
        ("bus:cue", "phones"),
        ("host:master", "phones"),
        ("a", "phones"),
    ];
    studio.change(&decks, &with_a_cue(&all));
    studio.listen();
    assert_stays(&studio.playback.stream, LEVEL);
    assert_stays(&studio.playback.outputs, 0.0);
    assert_stays(&studio.playback.phones, 1.5 * LEVEL);
}

#[test]
fn a_device_is_kept_from_clipping_by_what_has_no_limiter_and_by_more_than_full_scale() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let mut can_clip = |from: &str, volumes: [f32; 2]| {
        let windows = [(SPEAKERS, volumes[0]), ("phones", volumes[1])];
        studio.set_devices(vec![device(0, &windows)]);
        let edges = [(from, SPEAKERS), (from, "phones")];
        studio.change(&[&deck], &with_a_cue(&edges));
        let mut heard = SILENCE;
        studio.playback.current.mix_for(0, &mut heard)
    };

    for from in ["host:master", "host:monitor"] {
        assert!(!can_clip(from, [0.5, 0.5]), "{from}");
        assert!(can_clip(from, [0.5, 0.6]), "{from}");
    }
    for from in ["bus:cue", "a"] {
        assert!(can_clip(from, [0.1, 0.1]), "{from}");
    }
}

#[test]
fn what_goes_into_a_local_output_and_out_of_it_fades_and_the_stream_changes_no_bit() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let mut on = deck_routing(["a"]);
    on.edges.push(edge("host:monitor", SPEAKERS));
    let mut off = deck_routing(["a"]);
    off.manual_ports
        .push(Endpoint::new(SPEAKERS.parse().unwrap(), IN));
    studio.change(&[&deck], &on);

    studio.change(&[&deck], &off);
    assert_ramps(&studio.playback.outputs, LEVEL, 0.0);
    assert_stays(&studio.playback.stream, LEVEL);
    assert_eq!(studio.playback.graphs, 0);

    studio.change(&[&deck], &on);
    assert_ramps(&studio.playback.outputs, 0.0, LEVEL);
    assert_stays(&studio.playback.stream, LEVEL);
}

/// The deck `a` on the monitor, which goes to the Local Output through this node with the id `x`.
fn monitor_through(node: UtilityNode) -> Routing {
    let mut routing = deck_routing(["a"]);
    routing.nodes = vec![node];
    routing.edges.push(edge("host:monitor", "node:x"));
    routing.edges.push(edge("node:x", SPEAKERS));
    routing
}

#[test]
fn a_volume_that_changes_while_a_node_leaves_never_brings_that_back() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    studio.change(&[&deck], &monitor_through(gain("x", Some(0.0))));

    // It becomes another kind of node, so the one that leaves has the id of the one that comes.
    let next = monitor_through(ducker("x"));
    studio.change_while(&[&deck], &next, |wiring, playback| {
        let quieter = vec![device(0, &[(SPEAKERS, 0.5)])];
        wiring.set_devices(quieter, |graph| playback.take(graph));
        playback.play();
    });

    assert!(steepest(&studio.playback.outputs) < 0.001, "a click");
    assert_stays(&studio.playback.stream, LEVEL);
    studio.listen();
    assert_stays(&studio.playback.outputs, 0.5 * LEVEL);
}

#[test]
fn what_leaves_is_there_until_the_newest_graph_has_faded_it_out() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    studio.change(&[&deck], &with_a_cue(&[("a", SPEAKERS)]));
    let (wiring, playback) = (&mut studio.wiring, &mut studio.playback);
    let players = [deck.player.clone()];
    let routing = deck_routing(["a"]);

    let change = wiring.change(&players, &[], &routing, || 0, |graph| playback.take(graph));
    let change = change.expect("the bus leaves");
    // As for an encoder that starts.
    let newest = wiring.graph();

    assert!(!wiring.finish(&change, || 0, |_| panic!("it is too early")));
    playback.take(newest);
    assert!(wiring.finish(&change, || 0, |graph| playback.take(graph)));
}

#[test]
fn a_node_before_a_local_output_comes_and_goes_without_a_change_in_loudness() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    studio.change(&[&deck], &deck_routing(["a"]));

    studio.change(&[&deck], &monitor_through(gain("x", Some(0.0))));
    assert_stays(&studio.playback.outputs, LEVEL);
    studio.change(&[&deck], &deck_routing(["a"]));
    assert_stays(&studio.playback.outputs, LEVEL);

    // One that becomes another kind of node leaves first.
    studio.change(&[&deck], &monitor_through(gain("x", Some(0.0))));
    studio.change(&[&deck], &monitor_through(ducker("x")));
    assert!(steepest(&studio.playback.outputs) < 0.001, "a click");
    assert_eq!(
        studio.playback.outputs.last(),
        Some(&[[LEVEL; BLOCK_FRAMES]; 2])
    );
    assert_stays(&studio.playback.stream, LEVEL);
}

#[test]
fn a_device_that_two_layouts_share_plays_on_without_a_gap() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let next = ["next", "later"].map(|window| (window, LOCAL_OUTPUT_MODULE_ID));
    let next = default_routing(next.into_iter().chain([("a", DECK_MODULE_ID)]));
    studio.change(&[&deck], &deck_routing(["a"]));

    // The Local Outputs of the next layout don't have a device yet.
    studio.change(&[&deck], &next);
    assert_eq!(studio.playback.graphs, 0);
    let bits = samples(&studio.playback.outputs, 0);
    assert!(bits.iter().all(|sample| *sample == LEVEL));

    studio.set_devices(vec![device(0, &[("next", 1.0)])]);
    assert_eq!(studio.playback.graphs, 0);
    let bits = samples(&studio.playback.outputs, 0);
    assert!(bits.iter().all(|sample| *sample == LEVEL));

    studio.set_devices(vec![device(0, &[("next", 0.25), ("later", 0.25)])]);
    assert_eq!(studio.playback.graphs, 0);
    assert_ramps(&studio.playback.outputs, LEVEL, 0.5 * LEVEL);

    // The other device starts, and the first one is closed.
    studio.set_devices(vec![device(1, &[("later", 1.0)])]);
    assert_eq!(studio.playback.graphs, 1);
    assert_stays(&studio.playback.outputs, 0.0);
    assert_ramps(&studio.playback.phones, 0.0, LEVEL);
}

#[test]
fn a_device_that_plays_on_after_a_switch_never_plays_what_its_old_layout_did_not() {
    let mut studio = Studio::new();
    let decks = [studio.playing_deck("a"), studio.playing_deck("b")];
    let decks = [&decks[0], &decks[1]];
    let next = [("a", DECK_MODULE_ID), ("next", LOCAL_OUTPUT_MODULE_ID)];
    studio.change(&decks, &with_a_cue(&[("bus:cue", SPEAKERS)]));

    // The bus of the old layout is gone, and nothing takes its place on the device.
    studio.change(&decks[..1], &default_routing(next));
    studio.listen();
    assert_stays(&studio.playback.outputs, 0.0);

    studio.set_devices(vec![device(0, &[("next", 1.0)])]);
    assert_ramps(&studio.playback.outputs, 0.0, LEVEL);
}

const TONE: f32 = 97.0;

/// A deck that plays a tone, on the stream and on the speakers and the phones. The devices of those
/// start with it.
fn with_a_tone(devices: Vec<PlayingDevice>) -> (Studio, TestDeck) {
    let mut studio = Studio::new();
    let song = song(studio.directory.path(), "tone.wav", |frame| {
        let turns = TONE * frame as f32 / SAMPLE_RATE as f32;
        let sample = (std::f32::consts::TAU * turns).sin();
        [(sample * 16_000.0) as i16, (sample * 8_000.0) as i16]
    });
    let deck = studio.deck("a", &song);
    let windows = [
        ("a", DECK_MODULE_ID),
        (SPEAKERS, LOCAL_OUTPUT_MODULE_ID),
        ("phones", LOCAL_OUTPUT_MODULE_ID),
    ];
    studio.change(&[&deck], &default_routing(windows));
    studio.set_devices(devices);
    studio.playback.start_over();
    deck.play();
    studio.playback.play();
    (studio, deck)
}

/// Checks that `heard` is the stream from `first_frame` on, this much later and to the bit. A gain of
/// 1.0 leaves the monitor as it is, which plays the same here.
#[track_caller]
fn assert_late(heard: &[Block], stream: &[Block], delay_ms: usize, first_frame: usize) {
    let late = delay_ms * SAMPLE_RATE as usize / 1000;
    for channel in 0..2 {
        let (heard, stream) = (samples(heard, channel), samples(stream, channel));
        let start = first_frame.max(late);
        assert!(heard.len() > start, "too short to tell");
        let other = (start..heard.len()).find(|frame| heard[*frame] != stream[*frame - late]);
        assert_eq!(other, None, "the first frame that is another one");
    }
}

/// Checks that the sound has no step that a tone or a fade between two places in it doesn't have.
#[track_caller]
fn assert_no_click(blocks: &[Block]) {
    let slope = 0.5 * std::f32::consts::TAU * TONE / SAMPLE_RATE as f32;
    let fade = 2.0 * 0.5 / FADE_FRAMES as f32;
    let steepest = steepest(blocks);
    assert!(steepest < 1.01 * (slope + fade), "a click of {steepest}");
}

#[test]
fn one_output_is_late_by_its_delay_and_the_others_and_the_stream_are_not() {
    let (mut studio, _deck) = with_a_tone(vec![
        device(0, &[(SPEAKERS, 1.0)]),
        delayed(1, &[("phones", 1.0, 9)]),
    ]);
    studio.playback.play();

    let Playback {
        stream,
        outputs,
        phones,
        ..
    } = &studio.playback;
    assert_late(outputs, stream, 0, 0);
    assert_late(phones, stream, 9, 0);
    assert_silent(&phones[..1]);
    assert_no_click(phones);
}

#[test]
fn two_outputs_on_one_device_each_have_their_own_delay() {
    let devices = |delays: [u64; 2]| {
        let [first, second] = delays;
        vec![delayed(
            0,
            &[(SPEAKERS, 0.5, first), ("phones", 0.25, second)],
        )]
    };
    let (mut studio, _deck) = with_a_tone(devices([0, 20]));
    for _ in 0..3 {
        studio.playback.play();
    }

    let heard_with = |playback: &Playback, lates: [usize; 2], first_frame: usize| {
        let (heard, stream) = (&playback.outputs, &playback.stream);
        let (heard, stream) = (samples(heard, 0), samples(stream, 0));
        for frame in first_frame..heard.len() {
            let [first, second] = lates.map(|late| stream[frame - late]);
            let expected = 0.5 * first + 0.25 * second;
            assert!((heard[frame] - expected).abs() < 1e-6, "frame {frame}");
        }
    };
    // Nothing changes when the other window comes first in the layout.
    let mut reversed = devices([0, 20]);
    reversed[0].windows.reverse();
    studio.go_on_with(reversed);
    heard_with(&studio.playback, [0, 960], 960);

    // They get the delay of each other, and then have the same one.
    let changed_at = studio.playback.outputs.len() * BLOCK_FRAMES;
    for _ in 0..3 {
        studio.go_on_with(devices([20, 0]));
    }
    heard_with(
        &studio.playback,
        [960, 0],
        changed_at + 960 + 3 * FADE_FRAMES,
    );
    let changed_at = studio.playback.outputs.len() * BLOCK_FRAMES;
    for _ in 0..3 {
        studio.go_on_with(devices([20, 20]));
    }
    heard_with(
        &studio.playback,
        [960, 960],
        changed_at + 960 + 3 * FADE_FRAMES,
    );
    assert_no_click(&studio.playback.outputs);
}

#[test]
fn a_delay_that_the_user_moves_never_clicks_and_changes_no_bit_of_the_rest() {
    let devices = |delay_ms: u64| {
        vec![
            device(0, &[(SPEAKERS, 1.0)]),
            delayed(1, &[("phones", 1.0, delay_ms)]),
        ]
    };
    let (mut studio, _deck) = with_a_tone(devices(0));

    for delay_ms in (1..=60).chain((0..60).rev().step_by(7)).chain([45]) {
        studio.go_on_with(devices(delay_ms));
    }
    // The first move puts the delay in, and the others only set it.
    assert_eq!(studio.playback.graphs, 1);
    let moved = studio.playback.outputs.len();
    studio.playback.play();

    let Playback {
        stream,
        outputs,
        phones,
        ..
    } = &studio.playback;
    assert_late(outputs, stream, 0, 0);
    assert_late(phones, stream, 45, moved * BLOCK_FRAMES);
    assert_no_click(phones);
}

/// With a limiter, all that plays on the device would be 2 ms later from then on.
#[test]
fn outputs_that_get_different_delays_bring_no_limiter_on_their_device() {
    // The first two can add up to a bit more than 1.0 while one goes down and the other goes up.
    for [first, second] in [[0.33, 0.67], [0.46, 0.54], [0.5, 0.5]] {
        let devices = |delay_ms| {
            vec![delayed(
                0,
                &[(SPEAKERS, first, 0), ("phones", second, delay_ms)],
            )]
        };
        let (mut studio, _deck) = with_a_tone(devices(0));
        let mut heard = SILENCE;
        for delay_ms in [5, 20, 0] {
            let playback = &mut studio.playback;
            let wiring = &mut studio.wiring;
            wiring.set_devices(devices(delay_ms), |graph| playback.current = graph);
            for _ in 0..8 {
                playback.timeline.render(&mut playback.current);
                assert!(!playback.current.mix_for(0, &mut heard), "{first}");
            }
        }
    }
}

#[test]
fn a_delay_that_goes_back_to_zero_leaves_the_graph_without_changing_a_bit() {
    let devices = |delay_ms: u64| vec![delayed(0, &[(SPEAKERS, 1.0, delay_ms)])];
    let (mut studio, _deck) = with_a_tone(devices(0));
    assert!(!studio.go_on_with(devices(5)));
    assert_eq!(studio.playback.graphs, 1);

    assert!(studio.go_on_with(devices(0)));
    assert_eq!(studio.playback.graphs, 1);
    let is_back_at = studio.playback.outputs.len() * BLOCK_FRAMES;
    assert!(!studio.go_on_with(devices(0)));
    assert_eq!(studio.playback.graphs, 2);
    studio.go_on_with(devices(0));
    assert_eq!(studio.playback.graphs, 2);

    let Playback {
        stream, outputs, ..
    } = &studio.playback;
    assert_late(outputs, stream, 0, is_back_at);
    assert_no_click(outputs);
}

#[test]
fn a_device_that_two_layouts_share_plays_on_without_a_gap_at_the_same_delay() {
    let (mut studio, deck) = with_a_tone(vec![delayed(0, &[(SPEAKERS, 1.0, 9)])]);
    let next = [("a", DECK_MODULE_ID), ("next", LOCAL_OUTPUT_MODULE_ID)];
    let stream = mem::take(&mut studio.playback.stream);

    studio.change(&[&deck], &default_routing(next));
    let stream = [stream, mem::take(&mut studio.playback.stream)].concat();
    let heard = mem::take(&mut studio.playback.outputs);
    studio.set_devices(vec![delayed(0, &[("next", 1.0, 9)])]);

    assert_eq!(studio.playback.graphs, 0);
    let stream = [stream, mem::take(&mut studio.playback.stream)].concat();
    let heard = [heard, mem::take(&mut studio.playback.outputs)].concat();
    let before = stream.len() - heard.len();
    let late = 9 * SAMPLE_RATE as usize / 1000;
    let (stream, heard) = (samples(&stream, 0), samples(&heard, 0));
    assert!(before * BLOCK_FRAMES > late);
    assert!(heard == stream[before * BLOCK_FRAMES - late..][..heard.len()]);
}

/// Both on the speakers, each with a delay in milliseconds.
fn first_and_second(volumes: [f32; 2], delays: [u64; 2]) -> Vec<PlayingDevice> {
    let windows = [
        (SPEAKERS, volumes[0], delays[0]),
        ("phones", volumes[1], delays[1]),
    ];
    vec![delayed(0, &windows)]
}

/// The first output has to play on, and the second one to go from the old delay to the new one in one
/// fade, once there is enough sound for it. So nothing comes too early, twice or not at all.
#[track_caller]
fn assert_second_goes_over(
    playback: &Playback,
    volumes: [f32; 2],
    delays: [[u64; 2]; 2],
    changed_at: usize,
    what: &str,
) {
    let (heard, stream) = (samples(&playback.outputs, 0), samples(&playback.stream, 0));
    let plays = |[first, second]: [u64; 2], frame: usize| {
        let late = |delay_ms: u64| stream[frame - delay_ms as usize * 48];
        let expected = volumes[0] * late(first) + volumes[1] * late(second);
        (heard[frame] - expected).abs() < 1e-5
    };
    let [old, new] = delays;
    let goes_at = (changed_at..heard.len()).find(|frame| !plays(old, *frame));
    let goes_at = goes_at.unwrap_or_else(|| panic!("{what}: it never goes over"));
    let waited = goes_at - changed_at;
    let longest = new[1] as usize * 48 + FADE_FRAMES + 2 * BLOCK_FRAMES;
    assert!(waited <= longest, "{what}: it waited {waited} frames");
    let after = goes_at + FADE_FRAMES + BLOCK_FRAMES;
    assert!(after + FADE_FRAMES < heard.len(), "{what}: too short");
    let other = (after..heard.len()).find(|frame| !plays(new, *frame));
    assert_eq!(
        other,
        None,
        "{what}: {} frames after the change",
        goes_at - changed_at
    );
    assert_no_click(&playback.outputs);
}

#[test]
fn an_output_that_gets_a_delay_of_its_own_plays_on_at_the_old_one_until_then() {
    // The delays of the two over time. Only the last change is the one to check.
    for delays in [
        &[[200, 200], [200, 300]][..],
        &[[200, 200], [200, 90]],
        &[[200, 200], [200, 0]],
        &[[0, 0], [0, 300]],
        &[[200, 190], [200, 200], [200, 205]],
        &[[0, 200], [0, 0], [0, 205]],
    ] {
        for volumes in [[0.5, 0.25], [0.0, 1.0]] {
            // With and without the looks in between that take out what is silent.
            for looks in [0, 3] {
                let what = format!("{delays:?} at {volumes:?} after {looks} looks");
                let (mut studio, _deck) = with_a_tone(first_and_second(volumes, delays[0]));
                for _ in 0..16 {
                    studio.playback.play();
                }
                let (last, before) = delays[1..].split_last().unwrap();
                for step in before {
                    for _ in 0..=looks {
                        studio.go_on_with(first_and_second(volumes, *step));
                    }
                }
                let old = delays[delays.len() - 2];
                let changed_at = studio.playback.outputs.len() * BLOCK_FRAMES;

                studio.go_on_with(first_and_second(volumes, *last));
                for _ in 0..20 {
                    studio.playback.play();
                }

                let changes = [old, *last];
                assert_second_goes_over(&studio.playback, volumes, changes, changed_at, &what);
                studio.go_on_with(first_and_second(volumes, *last));
                assert!(
                    !studio.go_on_with(first_and_second(volumes, *last)),
                    "{what}"
                );
            }
        }
    }
}

#[test]
fn an_output_that_shares_and_leaves_again_in_every_block_never_clicks() {
    let devices = |delay_ms| first_and_second([0.5, 0.25], [0, delay_ms]);
    let (mut studio, _deck) = with_a_tone(devices(0));

    for step in 0..120 {
        studio.next_block_with(devices([0, 3, 0, 0, 7, 0, 0, 0, 12][step % 9]));
    }
    for _ in 0..4 {
        studio.go_on_with(devices(0));
    }

    assert_no_click(&studio.playback.outputs);
}

/// What comes first in the layout doesn't take the sound of the one that plays.
#[test]
fn an_output_plays_on_when_another_one_with_the_same_delay_comes_to_its_device() {
    let (mut studio, _deck) = with_a_tone(vec![delayed(0, &[("phones", 0.5, 200)])]);
    for _ in 0..16 {
        studio.playback.play();
    }
    let comes_at = studio.playback.outputs.len() * BLOCK_FRAMES;

    studio.go_on_with(first_and_second([0.25, 0.5], [200, 200]));
    for _ in 0..16 {
        studio.playback.play();
    }

    let shares = [(200, 0.5), (200, 0.25)];
    assert_second_comes(&studio.playback, shares, comes_at);
}

#[test]
fn an_output_that_comes_right_after_another_one_left_plays_nothing_of_that_one() {
    let first = device(0, &[(SPEAKERS, 0.5)]);
    let (mut studio, _deck) = with_a_tone(first_and_second([0.5, 0.25], [0, 200]));
    for _ in 0..16 {
        studio.playback.play();
    }
    studio.next_block_with(vec![first]);
    let comes_at = (studio.playback.outputs.len() + 2) * BLOCK_FRAMES;

    let next = [(SPEAKERS, 0.5, 0), ("phones", 0.25, 300)];
    studio.next_block_with(vec![delayed(0, &next)]);
    for _ in 0..20 {
        studio.playback.play();
    }

    assert_second_comes(&studio.playback, [(0, 0.5), (300, 0.25)], comes_at);
}

/// Checks that the first output plays as before from this frame on, and that the second one is silent
/// for the length of its delay. Of both, `shares` has the delay and the volume.
#[track_caller]
fn assert_second_comes(playback: &Playback, shares: [(usize, f32); 2], comes_at: usize) {
    let (heard, stream) = (samples(&playback.outputs, 0), samples(&playback.stream, 0));
    let [(first_late, first_volume), (late, volume)] =
        shares.map(|(delay_ms, volume)| (delay_ms * 48, volume));
    for frame in comes_at..heard.len() {
        let second = match frame - comes_at {
            since if since + 2 * BLOCK_FRAMES < late => 0.0,
            since if since < late + FADE_FRAMES + BLOCK_FRAMES => continue,
            _ => volume * stream[frame - late],
        };
        let expected = first_volume * stream[frame - first_late] + second;
        assert!((heard[frame] - expected).abs() < 1e-5, "frame {frame}");
    }
    assert_no_click(&playback.outputs);
}

#[test]
fn an_output_that_comes_with_a_delay_is_silent_for_it_also_when_it_was_there_before() {
    let first = || vec![device(0, &[(SPEAKERS, 0.5)])];
    let both = |delay_ms| first_and_second([0.5, 0.25], [0, delay_ms]);
    let (mut studio, _deck) = with_a_tone(both(200));
    for _ in 0..16 {
        studio.playback.play();
    }
    studio.go_on_with(both(0));
    for _ in 0..3 {
        studio.go_on_with(first());
    }
    let comes_at = studio.playback.outputs.len() * BLOCK_FRAMES;

    studio.go_on_with(both(205));
    for _ in 0..16 {
        studio.playback.play();
    }

    assert_second_comes(&studio.playback, [(0, 0.5), (205, 0.25)], comes_at);
}

#[test]
fn a_device_that_comes_back_starts_softly_with_the_same_delay() {
    let (mut studio, _deck) = with_a_tone(vec![delayed(0, &[(SPEAKERS, 1.0, 9)])]);
    studio.go_on_with(Vec::new());
    studio.set_devices(vec![delayed(1, &[(SPEAKERS, 1.0, 9)])]);

    let Playback { stream, phones, .. } = &studio.playback;
    assert_silent(&phones[..1]);
    assert_no_click(phones);
    assert_late(phones, stream, 9, 9 * 48 + FADE_FRAMES);
}

/// A connection by hand from what a DJ hears of the microphone.
fn from_self_monitor(microphone: &str, to: &str) -> Edge {
    let mut edge = edge(microphone, to);
    edge.from.port = SELF_MONITOR.to_owned();
    edge
}

#[track_caller]
fn assert_silent(blocks: &[Block]) {
    assert!(!blocks.is_empty());
    let loudest = blocks.iter().flatten().flatten();
    let loudest = loudest.fold(0.0, |peak: f32, sample| peak.max(sample.abs()));
    assert_eq!(loudest, 0.0);
}

#[test]
fn a_microphone_is_on_the_stream_only_while_its_button_is_down() {
    let mut studio = Studio::new();
    let on_air = studio.microphone("mic");
    studio.microphones = vec![Arc::clone(&on_air)];
    let windows = [
        ("mic", MICROPHONE_MODULE_ID),
        (SPEAKERS, LOCAL_OUTPUT_MODULE_ID),
        ("phones", LOCAL_OUTPUT_MODULE_ID),
    ];
    let routing = default_routing(windows);
    studio.set_devices(vec![
        device(0, &[(SPEAKERS, 1.0)]),
        device(1, &[("phones", 1.0)]),
    ]);

    studio.change(&[], &routing);
    assert_silent(&studio.playback.stream);
    assert_silent(&studio.playback.outputs);

    // Its DJ hears it, in the first Local Output only, and nobody else.
    on_air.set_self_monitor(true);
    studio.listen();
    assert_silent(&studio.playback.stream);
    assert_ramps(&studio.playback.outputs, 0.0, LEVEL);
    assert_silent(&studio.playback.phones);

    // A new graph changes nothing about that.
    let deck = studio.playing_deck("a");
    studio.change(&[&deck], &routing);
    assert_eq!(studio.playback.graphs, 1);
    assert_silent(&studio.playback.stream);
    assert_stays(&studio.playback.outputs, LEVEL);

    on_air.set_talking(true);
    studio.listen();
    assert_fades(&studio.playback.stream, 0.0, LEVEL);
    assert_stays(&studio.playback.outputs, LEVEL);
    studio.change(&[], &routing);
    assert_stays(&studio.playback.stream, LEVEL);
    assert_silent(&studio.playback.phones);

    on_air.set_gain_db(None);
    studio.listen();
    assert_fades(&studio.playback.stream, LEVEL, 0.0);
    assert_ramps(&studio.playback.outputs, LEVEL, 0.0);
    on_air.set_gain_db(Some(0.0));
    studio.listen();

    on_air.set_talking(false);
    studio.listen();
    assert_fades(&studio.playback.stream, LEVEL, 0.0);
    assert_stays(&studio.playback.outputs, LEVEL);
}

#[test]
fn a_microphone_that_leaves_while_it_is_on_air_fades_out_and_one_that_comes_is_silent() {
    let mut studio = Studio::new();
    let old = studio.microphone("old");
    studio.microphones = vec![Arc::clone(&old)];
    old.set_talking(true);
    studio.change(&[], &default_routing([("old", MICROPHONE_MODULE_ID)]));
    studio.listen();
    assert_stays(&studio.playback.stream, LEVEL);

    studio.microphones = vec![studio.microphone("new")];
    studio.change(&[], &default_routing([("new", MICROPHONE_MODULE_ID)]));

    assert_fades(&studio.playback.stream, LEVEL, 0.0);
    studio.listen();
    assert_silent(&studio.playback.stream);
}

#[test]
fn what_a_dj_hears_of_a_microphone_never_gets_to_the_master_by_hand() {
    let ways: [Vec<Edge>; 5] = [
        vec![from_self_monitor("mic", "host:master")],
        vec![
            from_self_monitor("mic", "node:gain"),
            edge("node:gain", "host:master"),
        ],
        vec![
            from_self_monitor("mic", "bus:voice"),
            edge("bus:voice", "node:gain"),
            edge("node:gain", "host:master"),
        ],
        vec![
            from_self_monitor("mic", "host:monitor"),
            edge("host:monitor", "host:master"),
        ],
        vec![
            from_self_monitor("mic", "node:gain"),
            edge("node:gain", "bus:voice"),
            edge("bus:voice", "host:monitor"),
            edge("host:monitor", "host:master"),
        ],
    ];
    for edges in ways {
        let mut studio = Studio::new();
        let mic = studio.microphone("mic");
        mic.set_self_monitor(true);
        studio.microphones = vec![mic];
        let way = format!("{edges:?}");
        let mut routing = Routing {
            nodes: vec![gain("gain", Some(0.0))],
            buses: vec!["voice".parse().unwrap()],
            edges,
            ..Routing::default()
        };

        studio.change(&[], &routing);
        assert_silent(&studio.playback.stream);

        // The DJ hears it until the last connection to the master is there.
        let to_master = routing.edges.pop().unwrap();
        if to_master.from.node != "mic".parse().unwrap() {
            let from = to_master.from.node.to_string();
            routing.edges.push(edge(&from, SPEAKERS));
            studio.change(&[], &routing);
            studio.listen();
            assert_stays(&studio.playback.outputs, LEVEL);
            assert_silent(&studio.playback.stream);
        }
        routing.edges.push(to_master);
        studio.change(&[], &routing);
        assert_silent(&studio.playback.stream);
        studio.listen();
        assert!(
            studio.playback.stream.iter().all(|it| *it == SILENCE),
            "{way}"
        );
    }
}

fn delay(id: &str) -> UtilityNode {
    UtilityNode {
        id: id.to_owned(),
        params: UtilityParams::Delay {
            time_ms: 100.0,
            feedback: 0.9,
        },
    }
}

/// A chain of nodes that a sound stays in for seconds, and a bus.
fn with_delays(edges: &[(&str, &str)]) -> Routing {
    let eq = UtilityNode {
        id: "eq".to_owned(),
        params: UtilityParams::Eq {
            low_db: 0.0,
            mid_db: 0.0,
            high_db: 0.0,
        },
    };
    Routing {
        buses: vec!["echo".parse().unwrap()],
        ..routing(vec![delay("first"), eq, delay("second")], edges)
    }
}

/// A microphone that its DJ hears, in the first of `with_delays`, and with these other connections.
/// The delays are full of it.
fn studio_with_full_delays(edges: &[(&str, &str)]) -> Studio {
    let mut studio = Studio::new();
    let mic = studio.microphone("mic");
    mic.set_self_monitor(true);
    studio.microphones = vec![mic];
    let mut routing = with_delays(edges);
    routing.edges.push(from_self_monitor("mic", "node:first"));
    studio.change(&[], &routing);
    studio.play_for_a_while();
    assert_silent(&studio.playback.stream);
    assert!(studio.dj_hears_something());
    studio
}

impl Studio {
    /// Longer than the delays here.
    fn play_for_a_while(&mut self) {
        for _ in 0..20 {
            self.playback.play();
        }
    }

    fn dj_hears_something(&self) -> bool {
        let last = samples(&self.playback.outputs, 0).into_iter().last();
        last.unwrap() > 0.1
    }

    /// Makes these changes one after the other. Nothing gets on the stream meanwhile or after it.
    #[track_caller]
    fn assert_silent_through(&mut self, changes: &[&[(&str, &str)]]) {
        for edges in changes {
            self.change(&[], &with_delays(edges));
            assert_silent(&self.playback.stream);
        }
        self.play_for_a_while();
        assert_silent(&self.playback.stream);
    }
}

#[test]
fn a_delay_forgets_what_a_dj_heard_of_a_microphone_before_it_goes_to_the_master() {
    let to_speakers = ("node:first", SPEAKERS);
    let to_master = ("node:first", "host:master");
    let ways: [&[&[(&str, &str)]]; 5] = [
        &[&[to_master]],
        // What the delay still has counts, and not whether a microphone goes into it.
        &[&[to_speakers], &[to_master]],
        &[&[to_speakers], &[], &[to_master]],
        &[
            &[],
            &[("node:first", "bus:echo")],
            &[("node:first", "bus:echo"), ("bus:echo", "host:master")],
        ],
        // The bus comes from the delay, and goes to the master in the same change.
        &[
            &[("node:first", "bus:echo"), ("bus:echo", SPEAKERS)],
            &[("bus:echo", "host:master")],
        ],
    ];
    for changes in ways {
        let mut studio = studio_with_full_delays(&[to_speakers]);
        studio.assert_silent_through(changes);
    }
}

#[test]
fn a_chain_of_delays_forgets_what_a_dj_heard_of_a_microphone_before_it_goes_to_the_master() {
    let chain = [
        ("node:first", "node:eq"),
        ("node:eq", "bus:echo"),
        ("bus:echo", "node:second"),
        ("node:second", SPEAKERS),
    ];
    let mut studio = studio_with_full_delays(&chain);
    studio.assert_silent_through(&[&chain, &[], &[("node:second", "host:master")]]);

    // It gets from one delay into the other after the microphone left.
    let mut studio = studio_with_full_delays(&[("node:first", SPEAKERS)]);
    let on = [("node:first", "node:second"), ("node:second", SPEAKERS)];
    studio.change(&[], &with_delays(&on));
    studio.play_for_a_while();
    assert!(studio.dj_hears_something());
    studio.assert_silent_through(&[&[], &[("node:second", "host:master")]]);
}

#[test]
fn a_delay_forgets_what_a_dj_heard_of_a_microphone_whose_window_closed() {
    let to_speakers = [("node:first", SPEAKERS)];
    let mut studio = studio_with_full_delays(&to_speakers);

    studio.microphones.clear();
    let mut routing = with_delays(&to_speakers);
    routing.edges.push(from_self_monitor("mic", "node:first"));
    studio.change(&[], &routing);
    studio.listen();
    assert!(studio.dj_hears_something());

    studio.assert_silent_through(&[&to_speakers, &[("node:first", "host:master")]]);
}

/// A new node is a gap in the sound that goes through it, so it only comes when it has to.
#[test]
fn a_node_that_only_listens_to_a_microphone_or_is_new_already_stays() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let mic = studio.microphone("mic");
    mic.set_self_monitor(true);
    studio.microphones = vec![mic];
    let mut listens = routing(
        vec![ducker("ducker")],
        &[("a", "node:ducker"), ("node:ducker", "host:master")],
    );
    let mut key = sidechain("mic", "node:ducker");
    key.from.port = SELF_MONITOR.to_owned();
    listens.edges.push(key);
    studio.change(&[&deck], &listens);
    studio.change(&[&deck], &listens);
    assert_eq!(studio.playback.graphs, 0);

    let mut studio = studio_with_full_delays(&[("node:first", SPEAKERS)]);
    let to_master = with_delays(&[("node:first", "host:master")]);
    studio.change(&[], &to_master);
    studio.change(&[], &to_master);
    assert_eq!(studio.playback.graphs, 0);
}

/// As the engine does it: the change is over in the first block in which what leaves is silent.
#[test]
fn the_monitor_forgets_what_a_dj_heard_of_a_microphone_before_it_goes_to_the_master() {
    let mut studio = Studio::new();
    let mic = studio.microphone("mic");
    mic.set_self_monitor(true);
    studio.microphones = vec![mic];
    let mut routing = routing(vec![], &[("host:monitor", SPEAKERS)]);
    routing.edges.push(from_self_monitor("mic", "host:monitor"));
    studio.change(&[], &routing);
    studio.listen();
    assert_stays(&studio.playback.outputs, LEVEL);

    routing.edges.push(edge("host:monitor", "host:master"));
    let (mut timeline, mut stream) = (new_timeline(), Vec::new());
    let Studio {
        wiring,
        microphones,
        playback,
        ..
    } = &mut studio;
    let current = &mut playback.current;
    let change = wiring.change(&[], microphones, &routing, || 0, |graph| *current = graph);
    let change = change.expect("the microphone leaves the monitor");
    while !wiring.finish(&change, || 0, |graph| *current = graph) {
        timeline.render(current);
        stream.push(*current.output());
    }
    for _ in 0..BLOCKS {
        timeline.render(current);
        stream.push(*current.output());
    }

    assert_silent(&stream);
}

/// The engine plays nothing during these changes, so what leaves never fades out.
#[test]
fn the_monitor_forgets_what_a_dj_heard_of_a_microphone_while_the_engine_stalls() {
    let to_speakers = edge("host:monitor", SPEAKERS);
    let to_master = edge("host:monitor", "host:master");
    let at_once = vec![vec![to_speakers.clone(), to_master.clone()]];
    let after_it = vec![
        vec![to_speakers.clone()],
        vec![to_speakers.clone(), to_master],
    ];
    for changes in [at_once, after_it] {
        let mut studio = Studio::new();
        let mic = studio.microphone("mic");
        mic.set_self_monitor(true);
        studio.microphones = vec![mic];
        let mut before = routing(vec![], &[]);
        before.edges = vec![
            to_speakers.clone(),
            from_self_monitor("mic", "host:monitor"),
        ];
        studio.change(&[], &before);
        studio.listen();
        assert_stays(&studio.playback.outputs, LEVEL);

        let Studio {
            wiring,
            microphones,
            playback,
            ..
        } = &mut studio;
        for edges in changes {
            let mut routing = before.clone();
            routing.edges = edges;
            let current = &mut playback.current;
            let change = wiring.change(&[], microphones, &routing, || 0, |graph| *current = graph);
            while change
                .as_ref()
                .is_some_and(|change| !wiring.finish(change, || 0, |graph| *current = graph))
            {
                thread::sleep(Duration::from_millis(10));
            }
        }
        studio.listen();

        assert_silent(&studio.playback.stream);
    }
}

/// An encoder that runs.
struct RunningEncoder {
    tap_id: u64,
    reader: TapReader,
    heard: watch::Receiver<Heard>,
}

impl RunningEncoder {
    /// What it got since the last time.
    fn blocks(&mut self) -> Vec<Block> {
        std::iter::from_fn(|| self.reader.pop()).collect()
    }

    #[track_caller]
    fn assert_hears(&self, node: &str) {
        assert_eq!(*self.heard.borrow(), Heard::chosen(port_of(node)));
    }

    #[track_caller]
    fn assert_fell_back(&self) {
        let heard = self.heard.borrow();
        assert_eq!(heard.input, Endpoint::master());
        assert!(heard.has_fallen_back);
    }
}

fn port_of(node: &str) -> Endpoint {
    Endpoint::new(node.parse().unwrap(), OUT)
}

impl Studio {
    fn encoder(&mut self, tap_id: u64, node: &str) -> RunningEncoder {
        self.encoder_on(tap_id, port_of(node))
    }

    fn encoder_on(&mut self, tap_id: u64, port: Endpoint) -> RunningEncoder {
        let (tap, reader) = tap_ring(200 * BLOCKS);
        let heard = self.wiring.add_tap(tap_id, tap, port);
        self.playback.current = self.wiring.graph();
        RunningEncoder {
            tap_id,
            reader,
            heard,
        }
    }
}

/// Two decks. "a" is on the master, and "b" is in "talk" at half the level and nowhere else.
fn on_air_and_talk() -> Routing {
    let edges = [
        ("a", "host:master"),
        ("b", "node:half"),
        ("node:half", "bus:talk"),
    ];
    Routing {
        buses: vec!["talk".parse().unwrap()],
        ..routing(vec![gain("half", Some(-6.0))], &edges)
    }
}

/// The level of "talk" in that.
fn talk_level() -> f32 {
    LEVEL * 10_f32.powf(-6.0 / 20.0)
}

/// Checks that the encoder went from one level to the other over 10 ms or a bit more, without a step
/// or a gap.
#[track_caller]
fn assert_goes_over(blocks: &[Block], start: f32, end: f32) {
    let levels = samples(blocks, 0);
    let largest_step = 1.01 * (end - start).abs() / FADE_FRAMES as f32 + 1e-6;
    assert!((levels[0] - start).abs() <= largest_step, "{}", levels[0]);
    assert!((levels.last().unwrap() - end).abs() < 1e-5);
    assert!(steepest(blocks) <= largest_step, "{}", steepest(blocks));
    let between = start.min(end) - 1e-5..=start.max(end) + 1e-5;
    let outside = levels.iter().position(|level| !between.contains(level));
    assert_eq!(outside, None, "{:?}", outside.map(|frame| levels[frame]));
}

#[test]
fn an_encoder_hears_its_own_input_from_its_first_block_and_the_others_hear_the_master() {
    let mut studio = Studio::new();
    let decks = [studio.playing_deck("a"), studio.playing_deck("b")];
    let decks = [&decks[0], &decks[1]];
    studio.change(&decks, &on_air_and_talk());
    studio.listen();

    let inputs = ["host:master", "bus:talk", "node:half", "b", "a"];
    let mut encoders: Vec<RunningEncoder> = (1..)
        .zip(inputs)
        .map(|(tap_id, input)| studio.encoder(tap_id, input))
        .collect();
    studio.listen();

    let levels = [LEVEL, talk_level(), talk_level(), LEVEL, LEVEL];
    for ((encoder, input), level) in encoders.iter_mut().zip(inputs).zip(levels) {
        encoder.assert_hears(input);
        let heard = encoder.blocks();
        assert_eq!(heard.len(), studio.playback.stream.len());
        if input == "host:master" {
            assert!(heard == studio.playback.stream);
            continue;
        }
        // The limiter of the encoder is as late as that of the master.
        let expected = |frame| if frame < LOOKAHEAD_FRAMES { 0.0 } else { level };
        for (frame, sample) in samples(&heard, 1).into_iter().enumerate() {
            assert!((sample - expected(frame)).abs() < 1e-5, "{input}: {sample}");
        }
    }
    assert_stays(&studio.playback.stream, LEVEL);
}

#[test]
fn an_encoder_gets_another_input_while_it_runs_without_a_click_or_a_gap() {
    let mut studio = Studio::new();
    let decks = [studio.playing_deck("a"), studio.playing_deck("b")];
    let decks = [&decks[0], &decks[1]];
    let routing = on_air_and_talk();
    studio.change(&decks, &routing);
    studio.listen();
    let mut encoder = studio.encoder(1, "host:master");
    let mut other = studio.encoder(2, "host:master");
    studio.listen();
    encoder.blocks();
    other.blocks();

    let mut before = LEVEL;
    for (input, level) in [
        ("bus:talk", talk_level()),
        ("a", LEVEL),
        ("node:half", talk_level()),
        ("host:master", LEVEL),
        ("node:half", talk_level()),
        ("bus:talk", talk_level()),
        ("host:master", LEVEL),
    ] {
        studio.wiring.choose_input(encoder.tap_id, port_of(input));
        studio.change(&decks, &routing);

        encoder.assert_hears(input);
        let heard = encoder.blocks();
        assert_eq!(heard.len(), studio.playback.stream.len(), "{input}");
        assert_goes_over(&heard, before, level);
        // Nobody else notices.
        assert_stays(&studio.playback.stream, LEVEL);
        assert!(other.blocks() == studio.playback.stream);
        before = level;
    }

    // It is back on the tap of the master, bit for bit.
    studio.listen();
    assert!(encoder.blocks() == studio.playback.stream);
}

#[test]
fn an_encoder_that_goes_to_another_place_in_the_same_sound_stays_as_loud_all_the_time() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let edges = [
        ("a", "host:master"),
        ("a", "bus:talk"),
        ("bus:talk", "node:same"),
    ];
    let routing = Routing {
        buses: vec!["talk".parse().unwrap()],
        ..routing(vec![gain("same", Some(0.0))], &edges)
    };
    studio.change(&[&deck], &routing);
    studio.listen();
    let mut encoder = studio.encoder(1, "host:master");
    studio.listen();

    for input in [
        "bus:talk",
        "node:same",
        "a",
        "host:master",
        "a",
        "host:master",
    ] {
        studio.wiring.choose_input(1, port_of(input));
        studio.change(&[&deck], &routing);
        assert_stays(&encoder.blocks(), LEVEL);
    }
}

#[test]
fn an_encoder_hears_the_master_while_its_own_input_is_not_there() {
    let mut studio = Studio::new();
    let both = [studio.playing_deck("a"), studio.playing_deck("b")];
    let both = [&both[0], &both[1]];
    let all = on_air_and_talk();
    let without = routing(vec![], &[("a", "host:master")]);
    for (tap_id, input) in (1..).zip(["bus:talk", "node:half"]) {
        studio.change(&both, &all);
        studio.listen();
        let mut encoder = studio.encoder(tap_id, input);
        studio.listen();
        encoder.blocks();
        for _ in 0..2 {
            studio.change(&both, &without);
            encoder.assert_fell_back();
            assert_goes_over(&encoder.blocks(), talk_level(), LEVEL);
            studio.listen();
            assert!(encoder.blocks() == studio.playback.stream);

            studio.change(&both, &all);
            encoder.assert_hears(input);
            assert_goes_over(&encoder.blocks(), LEVEL, talk_level());
        }
    }
}

#[test]
fn an_encoder_hears_the_master_while_the_deck_or_microphone_that_it_hears_is_not_there() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let gone = studio.playing_deck("b");
    let microphone = studio.microphone("mic");
    microphone.set_talking(true);
    studio.microphones = vec![Arc::clone(&microphone)];
    let on_air = routing(
        vec![gain("half", Some(-6.0))],
        &[("a", "node:half"), ("node:half", "host:master")],
    );
    studio.change(&[&deck, &gone], &on_air);
    studio.listen();
    let mut of_deck = studio.encoder(1, "b");
    let mut of_microphone = studio.encoder(2, "mic");
    studio.listen();
    let _ = (of_deck.blocks(), of_microphone.blocks());

    studio.microphones.clear();
    studio.change(&[&deck], &on_air);

    of_deck.assert_fell_back();
    of_microphone.assert_fell_back();
    // The deck goes silent by itself, twice as fast as the master comes.
    let heard = of_deck.blocks();
    assert!(steepest(&heard) <= 3.0 * LEVEL / FADE_FRAMES as f32);
    assert!((samples(&heard, 0).last().unwrap() - talk_level()).abs() < 1e-5);
    assert_goes_over(&of_microphone.blocks(), LEVEL, talk_level());

    let back = studio.playing_deck("b");
    studio.microphones = vec![microphone];
    studio.change(&[&deck, &back], &on_air);

    of_deck.assert_hears("b");
    of_microphone.assert_hears("mic");
    studio.listen();
    let _ = (of_deck.blocks(), of_microphone.blocks());
    studio.listen();
    assert_stays(&of_deck.blocks(), LEVEL);
    assert_stays(&of_microphone.blocks(), LEVEL);
}

/// As during a switch to another layout.
#[test]
fn an_encoder_is_not_told_that_its_input_is_missing_while_that_may_come() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let on_air = routing(vec![], &[("a", "host:master")]);
    studio.change(&[&deck], &on_air);
    let missing = studio.encoder(1, "b");
    let comes = studio.encoder(2, "c");
    let goes_back = studio.encoder(3, "a");
    studio.wiring.set_inputs_may_come(true);
    studio.change(&[&deck], &on_air);
    for encoder in [&missing, &comes] {
        encoder.assert_hears("host:master");
    }
    goes_back.assert_hears("a");

    studio.wiring.choose_input(3, Endpoint::master());
    let coming = studio.playing_deck("c");
    studio.change(&[&deck, &coming], &on_air);

    missing.assert_hears("host:master");
    comes.assert_hears("c");
    goes_back.assert_hears("host:master");

    studio.wiring.set_inputs_may_come(false);
    studio.change(&[&deck, &coming], &on_air);

    missing.assert_fell_back();
    comes.assert_hears("c");
    goes_back.assert_hears("host:master");
}

/// Another layout can have another node under the same id.
#[test]
fn an_encoder_gets_silence_and_not_the_master_while_its_node_becomes_another_kind() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    let with = |node| Routing {
        edges: vec![edge("a", "node:own")],
        ..routing(vec![node], &[])
    };
    studio.change(&[&deck], &with(gain("own", Some(0.0))));
    studio.listen();
    let mut encoder = studio.encoder(1, "node:own");
    studio.listen();
    encoder.blocks();

    studio.change(&[&deck], &with(ducker("own")));

    encoder.assert_hears("node:own");
    let heard = encoder.blocks();
    assert_goes_over(&heard[..BLOCKS], LEVEL, 0.0);
    assert_goes_over(&heard[BLOCKS..], 0.0, LEVEL);
}

/// A start waits for nothing, so what isn't ready yet comes with the next change.
#[test]
fn an_encoder_that_comes_or_goes_while_another_change_waits_gets_its_input_with_the_next_one() {
    let mut studio = Studio::new();
    let decks = [studio.playing_deck("a"), studio.playing_deck("b")];
    let decks = [&decks[0], &decks[1]];
    let all = on_air_and_talk();
    studio.change(&decks, &all);
    let mut goes = studio.encoder(1, "bus:talk");
    goes.assert_hears("bus:talk");

    let mut comes = None;
    let mut fewer = all.clone();
    fewer.edges.remove(0);
    studio.change_while(&decks, &fewer, |wiring, playback| {
        wiring.remove_tap(1);
        let (tap, reader) = tap_ring(100 * BLOCKS);
        let heard = wiring.add_tap(2, tap, port_of("bus:talk"));
        playback.take(wiring.graph());
        comes = Some(RunningEncoder {
            tap_id: 2,
            reader,
            heard,
        });
    });

    let mut comes = comes.unwrap();
    comes.assert_hears("host:master");
    assert_silent(&comes.blocks());
    goes.blocks();
    studio.change(&decks, &fewer);
    comes.assert_hears("bus:talk");
    assert_goes_over(&comes.blocks(), 0.0, talk_level());
    assert!(goes.blocks().is_empty());

    // And one that goes while the change waits for something that has to leave before its input.
    let mut nodes = fewer.clone();
    nodes.nodes = vec![ducker("half")];
    studio.wiring.choose_input(2, port_of("node:half"));
    studio.change_while(&decks, &nodes, |wiring, _| wiring.remove_tap(2));
    assert_eq!(studio.wiring.tap_ids(), [0; 0]);
}

/// The ways from a microphone to `node:end`, over which its DJ hears it.
fn ways_to_an_end() -> [Vec<Edge>; 4] {
    [
        vec![from_self_monitor("mic", "node:end")],
        vec![
            from_self_monitor("mic", "node:gain"),
            edge("node:gain", "node:end"),
        ],
        vec![
            from_self_monitor("mic", "bus:voice"),
            edge("bus:voice", "node:gain"),
            edge("node:gain", "node:end"),
        ],
        vec![
            from_self_monitor("mic", "host:monitor"),
            edge("host:monitor", "node:end"),
        ],
    ]
}

#[test]
fn what_a_dj_hears_of_a_microphone_never_gets_to_an_encoder() {
    for edges in ways_to_an_end() {
        let mut studio = Studio::new();
        let mic = studio.microphone("mic");
        mic.set_self_monitor(true);
        studio.microphones = vec![mic];
        let mut routing = Routing {
            nodes: vec![gain("gain", Some(0.0)), gain("end", Some(0.0))],
            buses: vec!["voice".parse().unwrap()],
            edges,
            ..Routing::default()
        };
        routing.edges.push(edge("node:end", SPEAKERS));
        let mut encoder = studio.encoder(1, "host:master");
        studio.change(&[], &routing);
        studio.listen();
        assert_stays(&studio.playback.outputs, LEVEL);

        // It starts to listen there, stays there, and the DJ doesn't hear it that way any more.
        studio.wiring.choose_input(1, port_of("node:end"));
        studio.change(&[], &routing);
        encoder.assert_hears("node:end");
        studio.listen();
        assert_silent(&encoder.blocks());
        assert_silent(&studio.playback.outputs);
        // An encoder that starts there gets nothing of it either.
        let mut other = studio.encoder(2, "node:end");
        studio.change(&[], &routing);
        studio.listen();
        assert_silent(&other.blocks());

        // It goes on for the DJ once nobody streams it.
        for tap_id in [1, 2] {
            studio.wiring.choose_input(tap_id, port_of("host:master"));
        }
        studio.change(&[], &routing);
        studio.listen();
        assert_stays(&studio.playback.outputs, LEVEL);
        assert_silent(&encoder.blocks());
        assert_silent(&other.blocks());

        // One that starts while the DJ hears it waits for the next change.
        let mut late = studio.encoder(3, "node:end");
        late.assert_hears("host:master");
        studio.listen();
        studio.change(&[], &routing);
        late.assert_hears("node:end");
        studio.listen();
        assert_silent(&late.blocks());
        assert_silent(&studio.playback.stream);
    }
}

#[test]
fn an_encoder_never_hears_the_port_that_is_for_the_dj_alone() {
    let mut studio = Studio::new();
    let mic = studio.microphone("mic");
    mic.set_self_monitor(true);
    studio.microphones = vec![mic];
    let routing = default_routing([
        ("mic", MICROPHONE_MODULE_ID),
        (SPEAKERS, LOCAL_OUTPUT_MODULE_ID),
    ]);
    studio.change(&[], &routing);

    let mut encoder = studio.encoder_on(1, from_self_monitor("mic", SPEAKERS).from);
    studio.change(&[], &routing);
    studio.listen();

    encoder.assert_fell_back();
    assert_stays(&studio.playback.outputs, LEVEL);
    assert_silent(&encoder.blocks());
}

#[test]
fn a_delay_forgets_what_a_dj_heard_of_a_microphone_before_an_encoder_hears_it() {
    let to_speakers = ("node:first", SPEAKERS);
    let chain = [
        ("node:first", "node:eq"),
        ("node:eq", "bus:echo"),
        ("bus:echo", "node:second"),
        ("node:second", SPEAKERS),
    ];
    for (edges, input) in [
        (&[to_speakers][..], "node:first"),
        (&chain, "node:first"),
        (&chain, "node:eq"),
        (&chain, "bus:echo"),
        (&chain, "node:second"),
    ] {
        // It chooses the delay while the microphone goes into it, and after that.
        for is_gone in [false, true] {
            let mut studio = studio_with_full_delays(edges);
            let mut routing = with_delays(edges);
            if is_gone {
                studio.change(&[], &routing);
                assert!(studio.dj_hears_something());
            } else {
                routing.edges.push(from_self_monitor("mic", "node:first"));
            }
            let mut running = studio.encoder(1, "host:master");
            let mut starts = studio.encoder(2, input);
            starts.assert_hears("host:master");
            studio.wiring.choose_input(1, port_of(input));
            studio.change(&[], &routing);
            studio.play_for_a_while();
            for encoder in [&mut running, &mut starts] {
                encoder.assert_hears(input);
                assert_silent(&encoder.blocks());
            }
        }
    }
}

/// The engine plays nothing during the change, so what leaves never fades out.
#[test]
fn an_encoder_gets_nothing_of_what_a_dj_heard_of_a_microphone_while_the_engine_stalls() {
    for edges in ways_to_an_end() {
        let mut studio = Studio::new();
        let mic = studio.microphone("mic");
        mic.set_self_monitor(true);
        studio.microphones = vec![mic];
        let mut routing = Routing {
            nodes: vec![gain("gain", Some(0.0)), gain("end", Some(0.0))],
            buses: vec!["voice".parse().unwrap()],
            edges,
            ..Routing::default()
        };
        routing.edges.push(edge("node:end", SPEAKERS));
        studio.change(&[], &routing);
        studio.listen();
        assert_stays(&studio.playback.outputs, LEVEL);
        let mut encoder = studio.encoder(1, "node:end");

        let Studio {
            wiring,
            microphones,
            playback,
            ..
        } = &mut studio;
        let current = &mut playback.current;
        let change = wiring.change(&[], microphones, &routing, || 0, |graph| *current = graph);
        let change = change.expect("the microphone leaves");
        while !wiring.finish(&change, || 0, |graph| *current = graph) {
            thread::sleep(Duration::from_millis(10));
        }
        studio.listen();

        encoder.assert_hears("node:end");
        assert_silent(&encoder.blocks());
    }
}

/// The way from one layout to another, as `Decks::follow` has the engine go it: the sound of the old one
/// fades out in the graph that it plays in, and then the new graph comes.
#[test]
fn a_switch_to_another_layout_fades_out_and_in_again_and_no_encoder_misses_a_frame() {
    const FADE_BLOCKS: usize = 100;
    let mut studio = Studio::new();
    let old = [studio.playing_deck("a"), studio.playing_deck("b")];
    studio.change(&[&old[0], &old[1]], &on_air_and_talk());
    let mut encoders =
        [("host:master", LEVEL), ("bus:talk", talk_level())].map(|(input, level)| {
            let tap_id = level.to_bits().into();
            (studio.encoder(tap_id, input), input, level)
        });
    studio.listen();
    for (encoder, input, level) in &mut encoders {
        encoder.assert_hears(input);
        let before = samples(&encoder.blocks(), 0);
        assert!((before.last().unwrap() - *level).abs() < 1e-5);
    }

    let fade_frames = FADE_BLOCKS * BLOCK_FRAMES;
    let fade = Duration::from_secs_f64(fade_frames as f64 / f64::from(SAMPLE_RATE));
    for deck in &old {
        deck.player.player.close_over(fade);
    }
    studio.playback.start_over();
    while !old.iter().all(|deck| deck.player.player.is_closed()) {
        studio.playback.play();
    }
    let faded_in = studio.playback.stream.len();
    assert_eq!(faded_in, FADE_BLOCKS);
    let gain = |frame: usize| {
        let played = (frame + 1).saturating_sub(LOOKAHEAD_FRAMES);
        let left = fade_frames.saturating_sub(played) as f32 / fade_frames as f32;
        left * left
    };
    let mut heard = Vec::new();
    for (encoder, input, level) in &mut encoders {
        encoder.assert_hears(input);
        let blocks = encoder.blocks();
        assert_eq!(blocks.len(), faded_in);
        for channel in 0..2 {
            for (frame, sample) in samples(&blocks, channel).into_iter().enumerate() {
                let expected = *level * gain(frame);
                assert!(
                    (sample - expected).abs() < 1e-5,
                    "{input}, frame {frame}: {sample} is not {expected}"
                );
            }
        }
        heard.push(blocks);
    }

    let new = studio.playing_deck("c");
    studio.change(&[&new], &deck_routing(["c"]));

    let rendered = studio.playback.stream.len();
    for ((encoder, input, _), before) in encoders.iter_mut().zip(heard) {
        if *input == "host:master" {
            encoder.assert_hears(input);
        } else {
            encoder.assert_fell_back();
        }
        let blocks = encoder.blocks();
        assert_eq!(blocks.len(), rendered);
        let both = [before, blocks].concat();
        // An encoder that falls back fades to the master while the new deck fades in on that.
        let ramps_at_once = if *input == "host:master" { 1.0 } else { 2.0 };
        let largest_step = 1.01 * ramps_at_once * LEVEL / FADE_FRAMES as f32;
        assert!(steepest(&both) <= largest_step, "{}", steepest(&both));
        assert_eq!(both.last(), Some(&[[LEVEL; BLOCK_FRAMES]; 2]));
        let silent = samples(&both, 0).iter().filter(|it| **it == 0.0).count();
        assert!(silent < 2 * BLOCKS * BLOCK_FRAMES, "{silent}");
    }
}

/// Layouts that have the same decks in windows of their own, and a song goes along from the one to the
/// other.
mod songs_that_go_along {
    use super::*;

    /// A song of which every frame is another one, for a few seconds.
    fn counting(studio: &Studio, step: u32) -> PathBuf {
        song(studio.directory.path(), &format!("{step}.wav"), |frame| {
            let count = (frame * step % 8_192 + 1) as i16;
            [count, -count]
        })
    }

    /// A studio in which these decks play the counting songs, on the stream and on the speakers.
    fn playing(windows: &[&str]) -> (Studio, Vec<TestDeck>) {
        let mut studio = Studio::new();
        let decks: Vec<TestDeck> = windows
            .iter()
            .zip([1, 3])
            .map(|(window, step)| studio.deck(window, &counting(&studio, step)))
            .collect();
        decks.iter().for_each(TestDeck::play);
        let routing = deck_routing(windows.iter().copied());
        studio.change(&decks.iter().collect::<Vec<_>>(), &routing);
        (studio, decks)
    }

    fn go_along(decks: &mut [TestDeck], windows: &[&str]) -> Routing {
        for (deck, window) in decks.iter_mut().zip(windows) {
            deck.go_to(window);
        }
        deck_routing(windows.iter().copied())
    }

    /// Renders on until there are this many blocks since the recordings started over.
    fn play_until(studio: &mut Studio, blocks: usize) {
        while studio.playback.stream.len() < blocks {
            studio.playback.play_block();
        }
    }

    #[track_caller]
    fn assert_same(heard: &[Block], expected: &[Block]) {
        assert_eq!(heard.len(), expected.len());
        for channel in 0..2 {
            let heard = samples(heard, channel).into_iter();
            for (frame, (sample, same)) in heard.zip(samples(expected, channel)).enumerate() {
                assert_eq!(sample, same, "channel {channel}, frame {frame}");
            }
        }
    }

    /// Every sample of a switch is the one that would be there without it.
    fn assert_plays_on(windows: &[&str], windows_there: &[&str]) {
        let (mut studio, mut decks) = playing(windows);
        let (mut without, _decks) = playing(windows);
        let routing = go_along(&mut decks, windows_there);

        studio.change(&decks.iter().collect::<Vec<_>>(), &routing);

        assert_eq!(studio.playback.graphs, 0, "the graph is the same one");
        play_until(&mut studio, 40);
        without.playback.start_over();
        play_until(&mut without, 40);
        assert_ne!(without.playback.stream[39], SILENCE);
        assert_same(&studio.playback.stream, &without.playback.stream);
        assert_same(&studio.playback.outputs, &without.playback.outputs);
    }

    #[test]
    fn a_song_plays_on_without_a_sample_missing() {
        assert_plays_on(&["a"], &["evening-a"]);
    }

    #[test]
    fn two_songs_play_on_without_a_sample_missing() {
        assert_plays_on(&["a", "b"], &["evening-a", "evening-b"]);
    }

    #[test]
    fn a_song_plays_on_next_to_one_that_fades_out_as_its_deck_is_not_there() {
        const FADE_BLOCKS: usize = 50;
        let mut studio = Studio::new();
        let mut stays = studio.playing_deck("a");
        let leaves = studio.playing_deck("b");
        studio.change(&[&stays, &leaves], &deck_routing(["a", "b"]));
        let fade_frames = FADE_BLOCKS * BLOCK_FRAMES;
        let fade = Duration::from_secs_f64(fade_frames as f64 / f64::from(SAMPLE_RATE));

        studio.playback.start_over();
        leaves.player.player.close_over(fade);
        play_until(&mut studio, FADE_BLOCKS);
        for (frame, sample) in samples(&studio.playback.stream, 0).into_iter().enumerate() {
            let played = (frame + 1).saturating_sub(LOOKAHEAD_FRAMES);
            let left = fade_frames.saturating_sub(played) as f32 / fade_frames as f32;
            let expected = LEVEL + LEVEL * left * left;
            assert!((sample - expected).abs() < 1e-5, "frame {frame}: {sample}");
        }
        stays.go_to("evening-a");
        studio.change(&[&stays], &deck_routing(["evening-a"]));

        let heard = samples(&studio.playback.stream[1..], 0);
        assert!(heard.iter().all(|sample| *sample == LEVEL));
        assert!(leaves.player.player.is_closed());
    }

    #[test]
    fn after_two_quick_switches_and_back_every_sample_is_there() {
        let (mut studio, mut decks) = playing(&["a", "b"]);
        let (mut without, _decks) = playing(&["a", "b"]);
        studio.playback.start_over();
        let players = |decks: &[TestDeck]| -> Vec<EnginePlayer> {
            decks.iter().map(|deck| deck.player.clone()).collect()
        };

        for windows in [
            ["evening-a", "evening-b"],
            ["night-a", "night-b"],
            ["a", "b"],
        ] {
            let mut routing = go_along(&mut decks, &windows);
            routing.edges.push(edge("host:monitor", SPEAKERS));
            let players = players(&decks);
            let change = studio.wiring.change(
                &players,
                &[],
                &routing,
                || panic!("nothing new comes"),
                |_| panic!("there is a new graph"),
            );
            assert!(change.is_none(), "something leaves");
            studio.playback.play_block();
        }

        play_until(&mut studio, 40);
        without.playback.start_over();
        play_until(&mut without, 40);
        assert_same(&studio.playback.stream, &without.playback.stream);
        assert_same(&studio.playback.outputs, &without.playback.outputs);
    }

    #[test]
    fn a_song_that_goes_to_a_bus_in_the_other_layout_gets_there_without_a_dip() {
        let mut studio = Studio::new();
        let mut deck = studio.playing_deck("a");
        studio.change(&[&deck], &deck_routing(["a"]));
        deck.go_to("evening-a");
        let mut on_a_bus = routing(
            vec![],
            &[("evening-a", "bus:music"), ("bus:music", "host:master")],
        );
        on_a_bus.buses.push("music".parse().unwrap());

        studio.change(&[&deck], &on_a_bus);

        // Two limiters at most are in between, so the sound can be a little late but never goes away.
        let heard = samples(&studio.playback.stream, 0);
        let lowest = heard.iter().copied().fold(f32::MAX, f32::min);
        let highest = heard.iter().copied().fold(0.0, f32::max);
        assert!(lowest >= LEVEL - 1e-4, "{lowest}");
        assert!(highest <= LEVEL + 1e-4, "{highest}");
    }

    #[test]
    fn an_encoder_keeps_every_sample_of_the_deck_that_the_user_chose_also_when_names_change() {
        let (mut studio, mut decks) = playing(&["a", "b"]);
        let mut encoder = studio.encoder(1, "b");
        studio.listen();
        let before = samples(&encoder.blocks(), 0);
        encoder.assert_hears("b");

        let routing = go_along(&mut decks, &["evening-a", "evening-b"]);
        studio.wiring.open_layout();
        studio.change(&decks.iter().collect::<Vec<_>>(), &routing);
        encoder.assert_hears("b");
        let after = samples(&encoder.blocks(), 0);

        // The names of the two decks change places within the layout.
        decks[0].player.go_to("evening-a", vec!["b".to_owned()]);
        decks[1].player.go_to("evening-b", vec!["a".to_owned()]);
        studio.change(&decks.iter().collect::<Vec<_>>(), &routing);

        encoder.assert_hears("b");
        let heard = [before, after, samples(&encoder.blocks(), 0)].concat();
        // The limiter of the encoder starts with silence.
        let heard = &heard[LOOKAHEAD_FRAMES..];
        assert_eq!(heard.len(), 3 * BLOCKS * BLOCK_FRAMES - LOOKAHEAD_FRAMES);
        let count = |sample: f32| (sample * 32_768.0) as u32 - 1;
        for pair in heard.windows(2) {
            assert_eq!(count(pair[1]), (count(pair[0]) + 3) % 8_192);
        }
    }

    #[test]
    fn an_encoder_that_starts_after_the_switch_hears_the_deck_that_the_user_chose() {
        let mut studio = Studio::new();
        let [mut deck, mut other] = ["a", "b"].map(|window| studio.playing_deck(window));
        other.player.player.pause();
        studio.change(&[&deck, &other], &deck_routing(["a", "b"]));
        deck.go_to("evening-a");
        other.go_to("evening-b");
        studio.change(&[&deck, &other], &deck_routing(["evening-a", "evening-b"]));

        let mut silent = studio.encoder(1, "b");
        let mut loud = studio.encoder(2, "a");
        let mut by_its_window = studio.encoder(3, "evening-a");
        studio.listen();

        silent.assert_hears("b");
        loud.assert_hears("a");
        by_its_window.assert_hears("evening-a");
        let level = [[LEVEL; BLOCK_FRAMES]; 2];
        assert_eq!(silent.blocks().last(), Some(&SILENCE));
        assert_eq!(loud.blocks().last(), Some(&level));
        assert_eq!(by_its_window.blocks().last(), Some(&level));
    }

    #[test]
    fn a_device_that_plays_the_deck_itself_plays_on() {
        let (mut studio, mut decks) = playing(&["a"]);
        let (mut without, others) = playing(&["a"]);
        let directly = |window: &str, output: &str| {
            let mut routing = deck_routing([window]);
            routing.edges.push(edge(window, output));
            routing
        };
        studio.change(&[&decks[0]], &directly("a", SPEAKERS));
        without.change(&[&others[0]], &directly("a", SPEAKERS));
        decks[0].go_to("evening-a");

        studio.change(&[&decks[0]], &directly("evening-a", "evening-speakers"));
        studio.go_on_with(vec![device(0, &[("evening-speakers", 1.0)])]);

        play_until(&mut studio, 40);
        without.playback.start_over();
        play_until(&mut without, 40);
        assert_ne!(without.playback.outputs[39], SILENCE);
        assert_same(&studio.playback.outputs, &without.playback.outputs);
    }
}
