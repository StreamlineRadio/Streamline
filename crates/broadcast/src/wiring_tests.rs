//! What a change of the routing does to the sound, rendered block by block on the test thread.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::buses::{Buses, MAX_NAMED_BUSES};
use streamline_audio::graph::{Graph, GraphBuilder};
use streamline_audio::limiter::LOOKAHEAD_FRAMES;
use streamline_audio::master::MasterHandle;
use streamline_audio::player::PlayerHandle;
use streamline_audio::scheduler::{Timeline, timeline};
use streamline_audio::tap::tap_ring;
use streamline_audio::xruns::XrunCounters;
use streamline_audio::{BLOCK_FRAMES, Block, SAMPLE_RATE, SILENCE};
use streamline_core::routing::{
    Edge, Endpoint, IN, OUT, Origin, Routing, SIDECHAIN, TargetKind, UtilityNode, UtilityParams,
};
use streamline_media::{Deck, DeckEvent, ReadGate};

use crate::audio::EnginePlayer;
use crate::audio::tests::song;
use crate::test_host::deck_routing;
use crate::wiring::Wiring;

const FADE_FRAMES: usize = SAMPLE_RATE as usize / 100;
/// The blocks that play between two changes: more than a fade takes.
const BLOCKS: usize = 4;
/// What the songs here play all the time, on both channels.
const LEVEL: f32 = 0.25;

/// A wiring and what it plays. Each graph plays `BLOCKS` blocks as soon as it is there.
struct Studio {
    directory: tempfile::TempDir,
    wiring: Wiring,
    timeline: Timeline,
    current: Graph,
    graphs: usize,
    next_id: Cell<u32>,
    /// What the encoders get, and what the Local Outputs play.
    stream: Vec<Block>,
    outputs: Vec<Block>,
}

struct TestDeck {
    _deck: Deck,
    player: EnginePlayer,
}

impl TestDeck {
    fn play(&self) {
        self.player.player.play();
    }
}

fn new_timeline() -> Timeline {
    timeline(&XrunCounters::default()).1
}

fn buses() -> Buses {
    Buses::new(MasterHandle::default())
}

fn render(
    timeline: &mut Timeline,
    graph: &mut Graph,
    stream: &mut Vec<Block>,
    outputs: &mut Vec<Block>,
) {
    for _ in 0..BLOCKS {
        timeline.render(graph);
        stream.push(*graph.output());
        outputs.push(*graph.monitor());
    }
}

impl Studio {
    fn new() -> Self {
        let wiring = Wiring::new(buses());
        Self {
            directory: tempfile::tempdir().unwrap(),
            current: wiring.graph(),
            wiring,
            timeline: new_timeline(),
            graphs: 0,
            next_id: Cell::new(100),
            stream: Vec::new(),
            outputs: Vec::new(),
        }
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

    fn playing_deck(&self, window: &str) -> TestDeck {
        let deck = self.deck(window, &self.constant_song());
        deck.play();
        deck
    }

    /// Plays these decks as `routing` says. The recordings start over, so they have what the change
    /// did.
    fn change(&mut self, decks: &[&TestDeck], routing: &Routing) {
        let players: Vec<EnginePlayer> = decks.iter().map(|deck| deck.player.clone()).collect();
        let Studio {
            wiring,
            timeline,
            current,
            graphs,
            next_id,
            stream,
            outputs,
            ..
        } = self;
        stream.clear();
        outputs.clear();
        *graphs = 0;
        assert_eq!(routing.check(), Ok(()));
        wiring.change(
            &players,
            routing,
            || next_id.replace(next_id.get() + 1),
            |graph| {
                *current = graph;
                *graphs += 1;
                render(timeline, current, stream, outputs);
            },
        );
        self.play();
    }

    fn play(&mut self) {
        let (stream, outputs) = (&mut self.stream, &mut self.outputs);
        render(&mut self.timeline, &mut self.current, stream, outputs);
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

/// The steepest step between two frames.
fn steepest(blocks: &[Block]) -> f32 {
    let left = samples(blocks, 0);
    left.windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn the_decks_of_a_layout_sound_as_in_the_graph_that_was_in_the_code() {
    let mut studio = Studio::new();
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
    studio.change(&[&a, &b], &deck_routing(["a", "b"]));
    let silent_blocks = studio.stream.len();
    for deck in [&a, &b] {
        deck.play();
    }
    for _ in 0..5 {
        studio.play();
    }

    let mut builder = GraphBuilder::new();
    let nodes = buses().add_to(&mut builder);
    let before = decks(&studio);
    for deck in &before {
        let source = builder.add(deck.player.player.node());
        builder.connect(source, nodes.master.input);
        builder.connect(source, nodes.monitor.input);
    }
    let mut graph = builder.compile(nodes.master.output).unwrap();
    let (mut timeline, mut stream, mut outputs) = (new_timeline(), Vec::new(), Vec::new());
    for deck in &before {
        deck.play();
    }
    for _ in 0..5 {
        render(&mut timeline, &mut graph, &mut stream, &mut outputs);
    }

    let loudest = samples(&stream, 0).into_iter().fold(0.0, f32::max);
    assert!((0.8..1.0).contains(&loudest), "{loudest}");
    assert!(
        studio.stream[..silent_blocks]
            .iter()
            .all(|it| *it == SILENCE)
    );
    assert!(studio.stream[silent_blocks..] == stream);
    assert!(studio.outputs[silent_blocks..] == outputs);
}

#[test]
fn a_connection_that_goes_fades_out_and_the_sound_on_the_other_one_changes_no_bit() {
    let mut studio = Studio::new();
    let deck = studio.playing_deck("a");
    studio.change(&[&deck], &deck_routing(["a"]));
    assert_eq!(studio.graphs, 1);
    assert_fades(&studio.stream, 0.0, LEVEL);
    assert_fades(&studio.outputs, 0.0, LEVEL);

    studio.change(&[&deck], &routing(vec![], &[("a", "host:monitor")]));

    assert_eq!(studio.graphs, 2);
    assert_fades(&studio.stream, LEVEL, 0.0);
    assert_eq!(studio.stream.last(), Some(&SILENCE));
    let outputs = samples(&studio.outputs, 0);
    assert!(outputs.iter().all(|sample| *sample == LEVEL));

    studio.change(&[&deck], &deck_routing(["a"]));

    assert_eq!(studio.graphs, 1);
    assert_fades(&studio.stream, 0.0, LEVEL);
}

#[test]
fn an_encoder_gets_what_is_on_the_master_and_not_what_is_on_the_monitor() {
    let mut studio = Studio::new();
    let (tap, mut reader) = tap_ring(4 * BLOCKS);
    studio.wiring.add_tap(1, tap);
    let deck = studio.playing_deck("a");
    let mut encoder = || -> Vec<Block> { std::iter::from_fn(|| reader.pop()).collect() };

    studio.change(&[&deck], &routing(vec![], &[("a", "host:monitor")]));
    let heard_alone = encoder();
    assert_eq!(heard_alone.len(), 2 * BLOCKS);
    assert!(heard_alone.iter().all(|block| *block == SILENCE));
    assert_eq!(studio.outputs.last(), Some(&[[LEVEL; BLOCK_FRAMES]; 2]));

    studio.change(&[&deck], &routing(vec![], &[("a", "host:master")]));
    encoder();
    studio.play();
    assert!(
        encoder()
            .iter()
            .all(|block| *block == [[LEVEL; BLOCK_FRAMES]; 2])
    );
    assert_eq!(studio.outputs.last(), Some(&SILENCE));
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
    assert_eq!(studio.graphs, 2);
    assert_stays(&studio.stream, LEVEL);

    studio.change(&[&deck], &without);
    assert_eq!(studio.graphs, 2);
    assert_stays(&studio.stream, LEVEL);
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

    assert_eq!(studio.graphs, 0);
    assert_fades(&studio.stream, LEVEL, 0.0);
}

#[test]
fn a_node_that_becomes_another_kind_of_node_fades_out_and_in_again() {
    let mut studio = Studio::new();
    let [song, voice] = ["song", "voice"].map(|window| studio.playing_deck(window));
    let edges = [("song", "node:x"), ("node:x", "host:master")];
    let mut ducked = routing(vec![ducker("x")], &edges);
    ducked.edges.push(sidechain("voice", "node:x"));
    studio.change(&[&song, &voice], &ducked);
    studio.play();

    let as_gain = routing(vec![gain("x", Some(0.0))], &edges);
    studio.change(&[&song, &voice], &as_gain);

    assert_eq!(studio.graphs, 2);
    assert_eq!(studio.stream[BLOCKS - 1], SILENCE);
    assert_fades(&studio.stream[BLOCKS..], 0.0, LEVEL);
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
    assert_eq!(studio.stream.last(), Some(&SILENCE));

    studio.change(&[&deck], &through(None));

    assert!(studio.stream.iter().all(|block| *block == SILENCE));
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
    assert_eq!(studio.graphs, 1);

    studio.change(&[&deck], &same.clone());

    assert_eq!(studio.graphs, 0);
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

    assert_eq!(studio.graphs, 2);
    let stream = samples(&studio.stream, 0);
    assert!(stream[BLOCKS * BLOCK_FRAMES - 1].abs() < 1e-6);
    assert_eq!(stream.last(), Some(&LEVEL));
    let steepest = steepest(&studio.stream);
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
    assert_fades(&studio.stream, 0.0, LEVEL);
    assert!(studio.outputs.iter().all(|block| *block == SILENCE));

    let other = studio.playing_deck("b");
    studio.change(&[&deck, &other], &everything);
    assert_stays(&studio.stream, LEVEL);
    assert_fades(&studio.outputs, 0.0, LEVEL);

    // It is off, crashed or its deck failed: the window is still in the layout.
    studio.change(&[&deck], &everything);
    assert_stays(&studio.stream, LEVEL);
    assert_eq!(studio.outputs.last(), Some(&SILENCE));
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

    assert_eq!(studio.graphs, 2);
    // A deck that stops takes 5 ms.
    let steepest = steepest(&studio.stream);
    assert!(steepest <= 1.5 * LEVEL / 240.0, "{steepest}");
    assert_eq!(studio.stream.last(), Some(&[[LEVEL; BLOCK_FRAMES]; 2]));
    assert_eq!(studio.outputs.last(), Some(&[[LEVEL; BLOCK_FRAMES]; 2]));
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
    assert_eq!(studio.stream.last(), Some(&[[LEVEL; BLOCK_FRAMES]; 2]));

    studio.change(&[&deck], &with_buses("second"));

    assert_eq!(studio.graphs, 2);
    assert_eq!(studio.stream[BLOCKS - 1], SILENCE);
    assert_eq!(studio.stream.last(), Some(&[[LEVEL; BLOCK_FRAMES]; 2]));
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
    assert_eq!(studio.stream.last(), Some(&[[LEVEL; BLOCK_FRAMES]; 2]));

    ducked.edges.push(sidechain("voice", "node:duck"));
    studio.change(&[&song, &voice], &ducked);
    for _ in 0..5 {
        studio.play();
    }

    let level = studio.stream.last().unwrap()[0][BLOCK_FRAMES - 1];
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
    blocks += studio.stream.len();
    studio.change(&[&deck], &Routing::default());
    blocks += studio.stream.len();
    assert_eq!(studio.stream.last(), Some(&SILENCE));
    studio.change(&[&deck], &deck_routing(["a"]));
    blocks += studio.stream.len();

    let last_sample = studio.stream.last().unwrap()[0][BLOCK_FRAMES - 1];
    let last_frame = blocks * BLOCK_FRAMES - LOOKAHEAD_FRAMES;
    assert_eq!(last_sample * 32_768.0, last_frame as f32);
}
