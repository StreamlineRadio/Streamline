//! A deck playing through the engine on the null backend, with its position going to the store
//! over the fan-out thread, the way the app wires it.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use streamline_audio::SAMPLE_RATE;
use streamline_audio::backend::Backend;
use streamline_audio::block_ring::{BlockReader, block_ring};
use streamline_audio::clock::ClockState;
use streamline_audio::engine::Engine;
use streamline_audio::fan_out::FanOut;
use streamline_audio::graph::GraphBuilder;
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::player::PlayerHandle;
use streamline_audio::playhead::{DECK_INTERFACE, Playhead, playhead_publisher};
use streamline_core::store::{
    FieldType, InterfaceSchema, LIVE_INTERVAL, QUEUE_CAPACITY, Store, Subscription,
};
use streamline_media::{Deck, DeckEvent, ReadGate, SeekMode};

const WAIT: Duration = Duration::from_secs(10);

struct Rig {
    // Dropped in this order: the engine stops before what it renders from goes away.
    _engine: Engine,
    _fan_out: FanOut,
    device: BlockReader,
    deck: Deck,
    player: PlayerHandle,
    playhead: Playhead,
    positions: Subscription,
}

impl Rig {
    fn new() -> Self {
        let store = Arc::new(Store::new(1));
        store.register_interface(
            DECK_INTERFACE,
            InterfaceSchema::new().live_field("position", FieldType::Number),
        );
        let positions = store.subscribe(QUEUE_CAPACITY);
        let (deck, deck_output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        let player = PlayerHandle::new(deck_output);
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, &MasterHandle::default());
        let node = builder.add(player.node());
        builder.connect(node, bus.input);
        let (output, device) = block_ring(64);
        let clock = ClockState::new();
        let playhead = player.playhead(Arc::clone(&clock));
        let shown = playhead.clone();
        let (fan_out, levels) =
            FanOut::start(playhead_publisher(store, "deck-a", move || shown.clone())).unwrap();
        let engine = Engine::start(
            builder.compile(bus.output).unwrap(),
            Backend::Null.clock(clock),
            output,
            levels,
        )
        .unwrap();
        Self {
            _engine: engine,
            _fan_out: fan_out,
            device,
            deck,
            player,
            playhead,
            positions,
        }
    }

    /// The device takes what the engine rendered, so the output ring never fills.
    fn drain_device(&mut self) {
        while self.device.pop().is_some() {}
    }

    fn wait_for_event(&mut self) -> DeckEvent {
        let deadline = Instant::now() + WAIT;
        loop {
            self.drain_device();
            if let Ok(event) = self.deck.events().try_recv() {
                return event;
            }
            assert!(Instant::now() < deadline, "no deck event within 10 s");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The latest position the store has for the deck, if it changed in the last 300 ms.
    fn published_position(&mut self) -> Option<f64> {
        self.drain_device();
        let values = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                let live_from = Instant::now() + LIVE_INTERVAL;
                let next = async {
                    loop {
                        let live = self.positions.next(live_from).await.live;
                        if !live.is_empty() {
                            return live;
                        }
                    }
                };
                tokio::time::timeout(Duration::from_millis(300), next)
                    .await
                    .ok()
            })?;
        let live = values.iter().find(|live| live.field == "position")?;
        live.value.as_f64()
    }

    fn wait_until(&mut self, condition: impl Fn(&Self) -> bool, failure: &str) {
        let deadline = Instant::now() + WAIT;
        while !condition(self) {
            self.drain_device();
            assert!(Instant::now() < deadline, "{failure}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

#[test]
fn the_position_reaches_the_store_while_the_deck_plays_and_stops_with_it() {
    let mut rig = Rig::new();
    rig.deck.load(fixture("wav.wav"));
    assert!(matches!(rig.wait_for_event(), DeckEvent::Loaded { .. }));
    assert_eq!(rig.published_position(), None, "published before playing");

    rig.player.play();
    let mut positions = Vec::new();
    while positions.last().is_none_or(|position| *position < 0.25) {
        if let Some(position) = rig.published_position() {
            positions.push(position);
        }
        assert!(positions.len() < 1_000, "the position never reached 0.25 s");
    }
    assert!(
        positions.windows(2).all(|pair| pair[0] <= pair[1]),
        "{positions:?}"
    );

    rig.player.pause();
    rig.wait_until(
        |rig| !rig.playhead.reading().playing,
        "the engine never paused the player",
    );
    let resting = rig.playhead.reading().frames as f64 / f64::from(SAMPLE_RATE);
    let mut last = None;
    while let Some(position) = rig.published_position() {
        last = Some(position);
    }
    assert_eq!(last, Some(resting));
    assert!(resting >= *positions.last().unwrap());

    rig.deck.seek(Duration::from_secs(1), SeekMode::Exact);
    assert!(matches!(rig.wait_for_event(), DeckEvent::Seeked { .. }));
    rig.wait_until(
        |rig| rig.playhead.reading().frames == 48_000,
        "the player never reported the seek",
    );
    assert_eq!(rig.published_position(), None, "published while stopped");
}
