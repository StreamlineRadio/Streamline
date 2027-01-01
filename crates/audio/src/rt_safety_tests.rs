//! Every real-time path runs inside `assert_no_alloc` here: on the test thread, so the allocation
//! count can be read back, or on its own thread, whose count the engine's stats have.

use std::mem;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};
use streamline_core::logging;
use streamline_media::{Deck, DeckEvent, DeckFeed, SeekMode};

use crate::agc::AgcHandle;
use crate::backend::Backend;
use crate::block_ring::block_ring;
use crate::buses::{Buses, MAX_NAMED_BUSES};
use crate::clock::{ClockChoice, ClockSource, ClockState, EngineClock, TimerClock};
use crate::collector::uncollected;
use crate::crossfader::{CrossfaderHandle, Curve, INPUT_A, INPUT_B};
use crate::delay::DelayHandle;
use crate::ducker::{DuckerHandle, SIDECHAIN};
use crate::encoder_input::{EncoderInputHandle, MASTER, OWN};
use crate::engine::{Clock, Engine};
use crate::eq::{Band, EqHandle};
use crate::fade::FadeHandle;
use crate::fan_out::FanOut;
use crate::graph::{Graph, GraphBuilder, Node, swap_channel};
use crate::input_port::{InputPort, Inputs};
use crate::levels::level_ring;
use crate::live_key::LiveKey;
use crate::master::{MasterHandle, add_master_bus};
use crate::output_delay::OutputDelayHandle;
use crate::parameter::{ParameterHandle, parameter};
use crate::pipe::{OutputFormat, Pipes};
use crate::player::PlayerHandle;
use crate::realtime::build_output_stream;
use crate::scheduler::{QUEUE_CAPACITY, timeline};
use crate::sink::OutputSink;
use crate::tap::{TapHandle, tap_ring};
use crate::test_decks::{
    new_deck, ramp_samples, ramp_song, render_until_event, render_until_loaded,
};
#[cfg(target_os = "linux")]
use crate::test_device::silent_device_on;
use crate::test_device::{DEVICE_THREAD, microphone, silent_device};
use crate::test_nodes::{Constant, FreedOn, Gain, RampedGain, Sine, constant_graph};
use crate::utility::{Bus, GainHandle, add_meter};
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

fn allocations_in(work: impl FnOnce()) -> u32 {
    reset_violation_count();
    assert_no_alloc(work);
    violation_count()
}

#[test]
fn the_guard_catches_an_allocation() {
    assert_eq!(allocations_in(|| drop(Box::new(1))), 2);
}

#[test]
fn rendering_a_graph_does_not_allocate() {
    let mut builder = GraphBuilder::new();
    let source = builder.add_metered(
        1,
        Sine {
            frequency: 440.0,
            frame: 0,
        },
    );
    let output_node = builder.add(Gain(0.5));
    builder.connect(source, output_node);
    let mut graph = builder.compile(output_node).unwrap();

    assert_eq!(allocations_in(|| graph.render()), 0);
}

#[test]
fn ramping_a_parameter_does_not_allocate() {
    let (handle, parameter) = parameter(1.0);
    let mut builder = GraphBuilder::new();
    let source = builder.add(Sine {
        frequency: 440.0,
        frame: 0,
    });
    let output_node = builder.add(RampedGain(parameter));
    builder.connect(source, output_node);
    let mut graph = builder.compile(output_node).unwrap();

    handle.set(0.25);

    assert_eq!(
        allocations_in(|| {
            graph.render();
            handle.set(0.75);
            graph.render();
            graph.render();
        }),
        0
    );
}

#[test]
fn rendering_the_master_bus_does_not_allocate() {
    let mut builder = GraphBuilder::new();
    let master = MasterHandle::default();
    let bus = add_master_bus(&mut builder, &master);
    let source = builder.add(Sine {
        frequency: 440.0,
        frame: 0,
    });
    let hot = builder.add(Gain(4.0));
    builder.connect(source, hot);
    builder.connect(hot, bus.input);
    let mut graph = builder.compile(bus.output).unwrap();

    assert_eq!(
        allocations_in(|| {
            graph.render();
            master.set_level(0.5);
            master.set_muted(true);
            graph.render();
            graph.render();
        }),
        0
    );
}

#[test]
fn buses_that_come_and_go_do_not_allocate_on_the_render_thread() {
    let mut buses = Buses::new(MasterHandle::default());
    let graph_of = |buses: &Buses| {
        let mut builder = GraphBuilder::new();
        let nodes = buses.add_to(&mut builder);
        let hot = builder.add(Constant(4.0));
        for name in ["host:master", "host:monitor", "bus:1", "bus:8"] {
            if let Some(input) = nodes.input(&name.parse().unwrap()) {
                builder.connect(hot, input);
            }
        }
        builder.compile(nodes.master.output).unwrap()
    };
    let mut current = Box::new(graph_of(&buses));
    let (mut sender, mut receiver) = swap_channel(uncollected());

    for has_named_buses in [true, false] {
        for number in 1..=MAX_NAMED_BUSES {
            let name = number.to_string().parse().unwrap();
            if has_named_buses {
                buses.add(name).unwrap();
            } else {
                buses.remove(&name);
            }
        }
        sender.send(graph_of(&buses));
        assert_eq!(
            allocations_in(|| {
                current.render();
                buses.set_level(0.5);
                receiver.swap_in(&mut current);
                buses.set_muted(true);
                current.render();
            }),
            0
        );
    }
}

#[test]
fn handing_the_limiter_to_a_new_graph_does_not_allocate() {
    let master = MasterHandle::default();
    let hot_graph = || {
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, &master);
        let hot = builder.add(Constant(4.0));
        builder.connect(hot, bus.input);
        builder.compile(bus.output).unwrap()
    };
    let mut current = Box::new(hot_graph());
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(hot_graph());

    assert_eq!(
        allocations_in(|| {
            current.render();
            receiver.swap_in(&mut current);
            current.render();
        }),
        0
    );
}

#[test]
fn the_utility_nodes_do_not_allocate_also_when_a_ramp_goes_on_in_a_new_graph() {
    let gain = GainHandle::default();
    let utility_graph = || {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.5));
        let gain_node = builder.add(gain.node());
        let meter = add_meter(&mut builder, 1);
        let bus = builder.add(Bus);
        builder.connect(source, gain_node);
        builder.connect(gain_node, meter);
        builder.connect(meter, bus);
        builder.connect(source, bus);
        builder.compile(bus).unwrap()
    };
    let mut current = Box::new(utility_graph());
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(utility_graph());

    assert_eq!(
        allocations_in(|| {
            current.render();
            gain.set_gain_db(-6.0);
            current.render();
            receiver.swap_in(&mut current);
            current.render();
            gain.set_gain_db(f32::NEG_INFINITY);
            for _ in 0..3 {
                current.render();
            }
        }),
        0
    );
    assert_eq!(*current.output(), [[0.5; BLOCK_FRAMES]; CHANNELS]);
}

#[test]
fn the_input_of_an_encoder_does_not_allocate_also_when_it_turns_around_in_a_new_graph() {
    let encoder = EncoderInputHandle::from_master();
    let input_graph = |has_own: bool| {
        let mut builder = GraphBuilder::new();
        let master = builder.add(Constant(0.5));
        let own = builder.add(Constant(0.25));
        let input = builder.add(if has_own {
            encoder.to_own()
        } else {
            encoder.to_master()
        });
        builder.connect_to_input(master, input, MASTER);
        builder.connect_to_input(own, input, OWN);
        builder.compile(input).unwrap()
    };
    let mut current = Box::new(input_graph(true));
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(input_graph(false));

    assert_eq!(
        allocations_in(|| {
            // The first block fills the limiter, and the fade starts in the second.
            current.render();
            current.render();
            receiver.swap_in(&mut current);
            for _ in 0..3 {
                current.render();
            }
        }),
        0
    );
    assert_eq!(*current.output(), [[0.5; BLOCK_FRAMES]; CHANNELS]);
}

#[test]
fn a_connection_that_fades_does_not_allocate_also_when_it_turns_around_in_a_new_graph() {
    let fade = FadeHandle::silent();
    let fading_graph = |comes: bool| {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.5));
        let output_node = builder.add(Bus);
        let edge = builder.connect(source, output_node);
        if comes {
            builder.fade_in(edge, &fade);
        } else {
            builder.fade_out(edge, &fade);
        }
        builder.compile(output_node).unwrap()
    };
    let mut current = Box::new(fading_graph(true));
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(fading_graph(false));

    assert_eq!(
        allocations_in(|| {
            current.render();
            receiver.swap_in(&mut current);
            for _ in 0..3 {
                current.render();
            }
        }),
        0
    );
    assert!(current.fades().are_over());
    assert_eq!(*current.output(), SILENCE);
}

#[test]
fn a_crossfader_does_not_allocate_also_when_it_is_changed_and_goes_on_in_a_new_graph() {
    let crossfader = CrossfaderHandle::default();
    let crossfader_graph = || {
        let mut builder = GraphBuilder::new();
        let input_a = builder.add(Constant(0.5));
        let input_b = builder.add(Constant(0.25));
        let output_node = builder.add(crossfader.node());
        builder.connect_to_input(input_a, output_node, INPUT_A);
        builder.connect_to_input(input_b, output_node, INPUT_B);
        builder.compile(output_node).unwrap()
    };
    let mut current = Box::new(crossfader_graph());
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(crossfader_graph());

    assert_eq!(
        allocations_in(|| {
            current.render();
            for curve in [Curve::Linear, Curve::Cut, Curve::EqualPower] {
                crossfader.set_curve(curve);
                crossfader.set_position(-1.0);
                current.render();
                crossfader.set_position(1.0);
                current.render();
                receiver.swap_in(&mut current);
                for _ in 0..3 {
                    current.render();
                }
            }
        }),
        0
    );
    assert_eq!(*current.output(), [[0.25; BLOCK_FRAMES]; CHANNELS]);
}

#[test]
fn planned_events_do_not_allocate_also_when_the_queue_is_full_and_a_new_graph_takes_over() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, output) = new_deck();
    let player = PlayerHandle::new(output);
    let crossfader = CrossfaderHandle::default();
    let planned_graph = || {
        let mut builder = GraphBuilder::new();
        let input_a = builder.add(player.node());
        let output_node = builder.add(crossfader.node());
        builder.connect_to_input(input_a, output_node, INPUT_A);
        builder.compile(output_node).unwrap()
    };
    let mut current = Box::new(planned_graph());
    deck.load(ramp_song(directory.path(), 4_000));
    render_until_loaded(&deck, &mut current);
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(planned_graph());
    let xruns = XrunCounters::default();
    let (mut scheduler, mut timeline) = timeline(&xruns);

    assert_eq!(
        allocations_in(|| {
            timeline.render(&mut current);
            for block in 0..12 {
                let next_frame = scheduler.next_frame();
                let mut last = None;
                for event in 0..QUEUE_CAPACITY as u64 {
                    // Backwards, so there is something to sort. The first ones are late.
                    let frame = next_frame + 200 - 4 * event;
                    let fade = Duration::from_millis(event % 2);
                    last = Some(match event % 3 {
                        0 => scheduler.play_at(&player, frame),
                        1 => scheduler.stop_at(&player, frame, fade),
                        _ => scheduler.ramp_at(&crossfader, frame, 1.0 - event as f32 / 32.0, fade),
                    });
                }
                assert!(scheduler.play_at(&player, next_frame).is_err());
                assert!(scheduler.cancel(last.unwrap().unwrap()));
                if block == 6 {
                    receiver.swap_in(&mut current);
                }
                timeline.render(&mut current);
            }
            // Without a song, and one for a player that no graph has any more.
            deck.unload();
            timeline.render(&mut current);
            scheduler.play_at(&player, 0).unwrap();
            timeline.render(&mut current);
        }),
        0
    );
    assert!(xruns.late_events() > 0);
    assert!(player.faded() > 0);
}

#[test]
fn an_agc_does_not_allocate_also_when_it_changes_and_goes_on_in_a_new_graph() {
    let agc = AgcHandle::default();
    let master = MasterHandle::default();
    let agc_graph = || {
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, &master);
        let source = builder.add(Constant(0.5));
        let agc_node = builder.add(agc.node());
        builder.connect(source, agc_node);
        builder.connect(agc_node, bus.input);
        builder.compile(bus.output).unwrap()
    };
    let mut current = Box::new(agc_graph());
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(agc_graph());
    let gain_db = agc.gain_db();

    assert_eq!(
        allocations_in(|| {
            for _ in 0..100 {
                current.render();
            }
            agc.set_target_db(-30.0);
            agc.set_attack(Duration::from_millis(50));
            agc.set_release(Duration::from_millis(100));
            agc.set_max_gain_db(3.0);
            agc.set_gate_db(-60.0);
            current.render();
            receiver.swap_in(&mut current);
            for _ in 0..200 {
                current.render();
            }
        }),
        0
    );
    assert!((gain_db.get() + 24.0).abs() < 0.1, "{}", gain_db.get());
}

#[test]
fn a_ducker_an_eq_and_a_delay_do_not_allocate_also_when_they_change_and_go_on_in_a_new_graph() {
    let (ducker, eq, delay) = (
        DuckerHandle::default(),
        EqHandle::default(),
        DelayHandle::default(),
    );
    let voice = GainHandle::default();
    let effects_graph = || {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.5));
        let voice_node = builder.add(voice.node());
        let ducker_node = builder.add(ducker.node());
        let eq_node = builder.add(eq.node());
        let output_node = builder.add(delay.node());
        builder.connect(source, voice_node);
        builder.connect(source, ducker_node);
        builder.connect_sidechain(voice_node, ducker_node, SIDECHAIN);
        builder.connect(ducker_node, eq_node);
        builder.connect(eq_node, output_node);
        builder.compile(output_node).unwrap()
    };
    let mut current = Box::new(effects_graph());
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(effects_graph());
    let (_scheduler, mut timeline) = timeline(&XrunCounters::default());
    let gain_reduction_db = ducker.gain_reduction_db();

    assert_eq!(
        allocations_in(|| {
            for _ in 0..100 {
                timeline.render(&mut current);
            }
            assert!((gain_reduction_db.get() + 12.0).abs() < 0.1);
            voice.set_gain_db(f32::NEG_INFINITY);
            ducker.set_threshold_db(-20.0);
            ducker.set_depth_db(-6.0);
            ducker.set_attack(Duration::from_millis(50));
            ducker.set_hold(Duration::from_millis(100));
            ducker.set_release(Duration::from_millis(100));
            for band in [Band::Low, Band::Mid, Band::High] {
                eq.set_gain_db(band, 6.0);
            }
            delay.set_time(Duration::from_secs(2));
            delay.set_feedback(0.9);
            timeline.render(&mut current);
            receiver.swap_in(&mut current);
            for _ in 0..500 {
                timeline.render(&mut current);
            }
        }),
        0
    );
    assert_eq!(gain_reduction_db.get(), 0.0);
    assert!(current.output()[0][0] > 0.5);
}

#[test]
fn an_output_delay_does_not_allocate_also_when_it_gets_longer_or_goes() {
    let delay = OutputDelayHandle::new(Duration::ZERO);
    let gain = ParameterHandle::new(1.0);
    let graph_with = |has_delay: bool| {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.5));
        let plays = if has_delay {
            let node = builder.add(delay.node());
            builder.connect(source, node);
            node
        } else {
            source
        };
        builder.send(plays, 0, &gain, true);
        builder.compile(source).unwrap()
    };
    let mut current = Box::new(graph_with(true));
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(graph_with(false));
    let (_scheduler, mut timeline) = timeline(&XrunCounters::default());
    let mut heard = SILENCE;

    assert_eq!(
        allocations_in(|| {
            for asked in [500, 20, 0] {
                delay.set(Duration::from_millis(asked));
                for _ in 0..100 {
                    timeline.render(&mut current);
                    current.mix_for(0, &mut heard);
                }
            }
            assert!(delay.is_over());
            receiver.swap_in(&mut current);
            timeline.render(&mut current);
            current.mix_for(0, &mut heard);
        }),
        0
    );
    assert_eq!(heard, [[0.5; BLOCK_FRAMES]; 2]);
}

#[test]
fn setting_and_reading_a_live_key_does_not_allocate() {
    let key = LiveKey::new(0.0);
    let reader = key.clone();

    assert_eq!(
        allocations_in(|| {
            key.set(-6.0);
            assert_eq!(reader.get(), -6.0);
        }),
        0
    );
}

#[test]
fn rendering_into_taps_does_not_allocate_even_when_their_rings_overflow() {
    let (tap, mut reader) = tap_ring(2);
    let mut builder = GraphBuilder::new();
    let source = builder.add(Sine {
        frequency: 440.0,
        frame: 0,
    });
    let output_node = builder.add(Gain(0.5));
    builder.connect(source, output_node);
    builder.tap(source, &tap);
    let mut graph = builder.compile(output_node).unwrap();

    assert_eq!(
        allocations_in(|| {
            for _ in 0..5 {
                graph.render();
            }
            graph.tap_silence();
        }),
        0
    );
    assert_eq!(reader.dropped_blocks(), 4);
    assert!(reader.pop().is_some());
}

#[test]
fn pipes_do_not_allocate_or_free_whatever_happens_to_them() {
    let pipes = Pipes::default();
    let (output, input) = (pipes.output(), pipes.input());
    let pipe_graph = || {
        let mut builder = GraphBuilder::new();
        let source = builder.add(output.node());
        let output_node = builder.add(input.node());
        builder.connect(source, output_node);
        Box::new(builder.compile(output_node).unwrap())
    };
    let mut graph = pipe_graph();
    let (_scheduler, mut timeline) = timeline(&XrunCounters::default());
    let mut allocations = 0;
    let mut render = |graph: &mut Graph, blocks: usize| {
        allocations += allocations_in(|| {
            for _ in 0..blocks {
                timeline.render(graph);
            }
        });
    };
    let format = OutputFormat {
        stock: Duration::from_millis(20),
        ..OutputFormat::default()
    };
    let samples = [0.5; 4 * BLOCK_FRAMES * CHANNELS];
    let mut frames = [[0.0; CHANNELS]; BLOCK_FRAMES];

    let mut writer = output.open(format).unwrap();
    let mut reader = input.open(format.stock).unwrap();
    render(&mut graph, 1);
    writer.write(&samples).unwrap();
    // Late, and with a reader that is too slow.
    render(&mut graph, 10);
    assert_eq!(writer.underruns(), 1);
    reader.read(&mut frames).unwrap();
    writer.write(&samples).unwrap();
    render(&mut graph, 1);
    writer.clear();
    render(&mut graph, 1);
    writer.write(&samples).unwrap();
    render(&mut graph, 1);
    // Taken over twice, by one that nobody has any more when the render thread lets go of it.
    let gone_already = output.open(format).unwrap();
    drop((writer, gone_already));
    let mut writer = output.open(format).unwrap();
    drop(reader);
    drop(input.open(format.stock).unwrap());
    let _reader = input.open(format.stock).unwrap();
    render(&mut graph, 1);
    graph = pipe_graph();
    writer.write(&samples).unwrap();
    assert!(!writer.try_finish().unwrap());
    render(&mut graph, 5);
    assert!(writer.try_finish().unwrap());
    writer.write(&samples).unwrap();
    render(&mut graph, 1);
    drop((writer, output, input));
    render(&mut graph, 2);

    assert_eq!(allocations, 0);
}

#[test]
fn rendering_a_player_does_not_allocate_across_play_pause_volume_and_the_end_of_the_song() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, output) = new_deck();
    let player = PlayerHandle::new(output);
    let mut builder = GraphBuilder::new();
    let node = builder.add(player.node());
    let mut graph = builder.compile(node).unwrap();
    deck.load(ramp_song(directory.path(), 2_000));
    render_until_loaded(&deck, &mut graph);

    assert_eq!(
        allocations_in(|| {
            graph.render();
            player.play();
            graph.render();
            player.set_volume(0.5);
            graph.render();
            player.pause();
            graph.render();
            player.play();
            for _ in 0..10 {
                graph.render();
            }
        }),
        0
    );
    assert_eq!(player.ended(), 1);
}

#[test]
fn fading_a_player_out_does_not_allocate() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, output) = new_deck();
    let player = PlayerHandle::new(output);
    let mut builder = GraphBuilder::new();
    let node = builder.add(player.node());
    let mut graph = builder.compile(node).unwrap();
    deck.load(ramp_song(directory.path(), 4_000));
    render_until_loaded(&deck, &mut graph);
    player.play();

    assert_eq!(
        allocations_in(|| {
            graph.render();
            player.fade_out(Duration::from_millis(10));
            for _ in 0..4 {
                graph.render();
            }
        }),
        0
    );
    assert_eq!(player.faded(), 1);
}

#[test]
fn a_song_that_goes_silent_and_comes_back_for_a_read_that_stalls_does_not_allocate() {
    let (mut feed, output) = DeckFeed::new();
    let player = PlayerHandle::new(output);
    let mut builder = GraphBuilder::new();
    let node = builder.add(player.node());
    let mut graph = builder.compile(node).unwrap();
    feed.push(&ramp_samples(0..700));
    player.play();

    let mut render = || allocations_in(|| (0..3).for_each(|_| graph.render()));
    assert_eq!(render(), 0);
    assert_eq!(player.underruns(), 2);
    feed.push(&ramp_samples(700..2_000));
    assert_eq!(render(), 0);
    assert_eq!(player.underruns(), 2);
}

#[test]
fn handing_the_deck_to_a_new_graph_does_not_allocate() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, output) = new_deck();
    let player = PlayerHandle::new(output);
    let mut builder = GraphBuilder::new();
    let node = builder.add(player.node());
    let mut current = Box::new(builder.compile(node).unwrap());
    deck.load(ramp_song(directory.path(), 2_000));
    render_until_loaded(&deck, &mut current);
    let mut builder = GraphBuilder::new();
    let node = builder.add(player.node());
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(builder.compile(node).unwrap());
    player.play();

    assert_eq!(
        allocations_in(|| {
            receiver.swap_in(&mut current);
            current.render();
        }),
        0
    );
}

#[test]
fn closing_a_player_and_swapping_it_out_does_not_allocate_or_free_while_another_plays() {
    let directory = tempfile::tempdir().unwrap();
    let song = ramp_song(directory.path(), 6_000);
    let (staying_deck, output) = new_deck();
    let staying = PlayerHandle::new(output);
    let (leaving_deck, output) = new_deck();
    let leaving = PlayerHandle::new(output);
    let graph_of = |players: &[&PlayerHandle]| {
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, &MasterHandle::default());
        for (stable_id, player) in (1..).zip(players) {
            let node = builder.add_metered(stable_id, player.node());
            builder.connect(node, bus.input);
        }
        builder.compile(bus.output).unwrap()
    };
    let mut current = Box::new(graph_of(&[&staying, &leaving]));
    for deck in [&staying_deck, &leaving_deck] {
        deck.load(&song);
        render_until_loaded(deck, &mut current);
    }
    staying.play();
    leaving.play();

    let while_closing = allocations_in(|| {
        current.render();
        leaving.close();
        current.render();
        current.render();
    });

    assert!(leaving.is_closed());
    // The old graph is then the last to hold its audio, so a swap that dropped it would free that.
    drop((leaving, leaving_deck));
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(graph_of(&[&staying]));
    let while_swapping = allocations_in(|| {
        receiver.swap_in(&mut current);
        current.render();
    });

    assert_eq!((while_closing, while_swapping), (0, 0));
    assert!(staying.is_playing());
}

#[test]
fn stopping_rewinding_and_unloading_a_song_does_not_allocate() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, output) = new_deck();
    let player = PlayerHandle::new(output);
    let mut builder = GraphBuilder::new();
    let node = builder.add(player.node());
    let mut graph = builder.compile(node).unwrap();
    deck.load(ramp_song(directory.path(), 6_000));
    render_until_loaded(&deck, &mut graph);
    let allocations_until_the_start = |ask: &dyn Fn(), graph: &mut Graph| {
        player.play();
        graph.render();
        player.stop();
        ask();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut allocations = 0;
        while player.position() != Duration::ZERO {
            assert!(Instant::now() < deadline, "the song keeps its position");
            allocations += allocations_in(|| graph.render());
        }
        allocations
    };

    let while_rewinding = allocations_until_the_start(&|| deck.rewind_song(1), &mut graph);
    render_until_event(&deck, &mut graph);
    let while_unloading = allocations_until_the_start(&|| deck.unload(), &mut graph);

    assert_eq!((while_rewinding, while_unloading), (0, 0));
}

#[test]
fn swapping_in_a_graph_does_not_allocate() {
    let mut current = Box::new(constant_graph(0.5));
    let (mut sender, mut receiver) = swap_channel(uncollected());
    sender.send(constant_graph(0.25));

    assert_eq!(allocations_in(|| receiver.swap_in(&mut current)), 0);
}

#[test]
fn the_clocks_do_not_allocate() {
    let mut timer = TimerClock::new();
    let state = ClockState::new();
    let mut engine_clock = EngineClock::new(state.clone());

    assert_eq!(
        allocations_in(|| {
            timer.wait();
            timer.wait();
            engine_clock.wait();
        }),
        0
    );

    state.attach();
    assert_eq!(
        allocations_in(|| {
            state.advance(BLOCK_FRAMES as u32);
            engine_clock.wait();
            state.advance(BLOCK_FRAMES as u32);
            engine_clock.wait();
            state.lose();
            engine_clock.wait();
        }),
        0
    );
}

struct FreeRunning;

impl Clock for FreeRunning {
    fn wait(&mut self) -> u32 {
        thread::sleep(Duration::from_millis(1));
        1
    }
}

fn wait_for_blocks(engine: &Engine, blocks: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.stats().blocks < blocks {
        assert!(Instant::now() < deadline, "rendering stalled");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_stalled_control_side_never_stalls_rendering() {
    let (writer, _reader) = block_ring(4);
    let (fan_out, _fan_out_reader) = level_ring(4);
    let mut engine = Engine::start(constant_graph(0.5), FreeRunning, writer, fan_out).unwrap();
    // The thread asks for RT priority before its first block, which can take a while.
    wait_for_blocks(&engine, 1);

    // The control side sends faster than the render thread takes graphs, then stops.
    for _ in 0..10 {
        engine.send_graph(constant_graph(0.25));
    }
    let start = engine.stats().blocks;

    wait_for_blocks(&engine, start + 10);
}

#[test]
fn a_stalled_fan_out_never_stalls_rendering() {
    let (release, stuck) = std::sync::mpsc::channel::<()>();
    let (fan_out, feed) = FanOut::start(move |_| {
        // Stuck from the first frame on, until the sender is dropped.
        let _ = stuck.recv_timeout(Duration::from_secs(5));
    })
    .unwrap();
    let (writer, _reader) = block_ring(4);
    // 16 nodes fill the feed in 32 blocks.
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Constant(0.5));
    for stable_id in 1..16 {
        builder.add_metered(stable_id, Constant(0.5));
    }
    let graph = builder.compile(output_node).unwrap();
    let engine = Engine::start(graph, FreeRunning, writer, feed).unwrap();
    wait_for_blocks(&engine, 1);

    // The consumer is stuck from its first frame on, so the feed fills and overflows.
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.stats().fan_out_dropped_levels == 0 {
        assert!(Instant::now() < deadline, "the feed never overflowed");
        thread::sleep(Duration::from_millis(1));
    }
    let overflowed_at = engine.stats().blocks;
    wait_for_blocks(&engine, overflowed_at + 10);

    drop(release);
    drop(engine);
    drop(fan_out);
}

#[test]
fn a_tap_nobody_reads_never_stalls_rendering() {
    let (tap, reader) = tap_ring(2);
    let (writer, _reader) = block_ring(4);
    let (fan_out, _fan_out_reader) = level_ring(4);
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Constant(0.5));
    builder.tap(output_node, &tap);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        FreeRunning,
        writer,
        fan_out,
    )
    .unwrap();
    wait_for_blocks(&engine, 1);

    let deadline = Instant::now() + Duration::from_secs(5);
    while reader.dropped_blocks() == 0 {
        assert!(Instant::now() < deadline, "the tap never overflowed");
        thread::sleep(Duration::from_millis(1));
    }
    let overflowed_at = engine.stats().blocks;

    wait_for_blocks(&engine, overflowed_at + 10);
}

/// Every other block is late.
struct LateClock;

impl Clock for LateClock {
    fn wait(&mut self) -> u32 {
        thread::sleep(Duration::from_millis(1));
        2
    }
}

#[test]
fn the_render_loop_does_not_allocate() {
    let (writer, _reader) = block_ring(2);
    let (fan_out, _fan_out_reader) = level_ring(2);
    let mut engine = Engine::start(constant_graph(0.5), LateClock, writer, fan_out).unwrap();

    engine.send_graph(constant_graph(0.25));
    wait_for_blocks(&engine, 40);

    assert_eq!(engine.stats().realtime_violations, 0);
}

#[test]
fn the_render_loop_does_not_allocate_with_a_tap_through_a_swap_and_late_blocks() {
    let (tap, reader) = tap_ring(2);
    let (writer, _reader) = block_ring(2);
    let (fan_out, _fan_out_reader) = level_ring(2);
    let tapped_graph = |value: f32| {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Constant(value));
        builder.tap(output_node, &tap);
        builder.compile(output_node).unwrap()
    };
    let mut engine = Engine::start(tapped_graph(0.5), LateClock, writer, fan_out).unwrap();

    engine.send_graph(tapped_graph(0.25));
    wait_for_blocks(&engine, 40);

    assert_eq!(engine.stats().realtime_violations, 0);
    assert!(reader.dropped_blocks() > 0);
}

/// A silent node that does something once, in its first block.
struct Once<F>(Option<F>);

impl<F: FnOnce() + Send> Node for Once<F> {
    fn process(&mut self, _inputs: &[Block], _output: &mut Block) {
        if let Some(work) = self.0.take() {
            work();
        }
    }
}

#[test]
fn an_allocation_and_a_free_on_the_render_thread_are_counted() {
    let violations_of = |work: Box<dyn FnOnce() + Send>| {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Once(Some(work)));
        let graph = builder.compile(output_node).unwrap();
        let (levels, _meters_side) = level_ring(1);
        let engine = Engine::start_without_output_ring(graph, FreeRunning, levels).unwrap();
        wait_for_blocks(&engine, 3);
        engine.stats().realtime_violations
    };
    let song = vec![0.5_f32; BLOCK_FRAMES];

    // Calling a boxed closure frees its box, unless it captured nothing.
    assert_eq!(violations_of(Box::new(|| ())), 0);
    assert_eq!(violations_of(Box::new(|| mem::forget(Box::new(1)))), 1);
    assert_eq!(violations_of(Box::new(move || drop(song))), 2);
}

#[test]
fn an_allocation_and_a_free_in_the_callbacks_of_a_device_are_counted() {
    let xruns = XrunCounters::default();
    let stream_config = cpal::StreamConfig {
        channels: CHANNELS as cpal::ChannelCount,
        sample_rate: SAMPLE_RATE,
        buffer_size: cpal::BufferSize::Default,
    };
    let (errors, reported) = mpsc::channel();
    let mut boxed = Some(Box::new(1));
    let mut boxed_for_error = Some(Box::new(1));

    let stream = build_output_stream::<f32>(
        &silent_device("counted"),
        stream_config,
        Duration::from_secs(1),
        &xruns,
        move |_, _| drop(boxed.take()),
        move |_| {
            if let Some(boxed) = boxed_for_error.take() {
                mem::forget(Box::new(1));
                drop(boxed);
                assert_no_alloc::permit_alloc(|| errors.send(()).unwrap());
            }
        },
    )
    .unwrap();
    reported.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(stream);

    // The free in the data callback, and both in the error callback.
    assert_eq!(xruns.realtime_violations(), 3);
}

/// What the thread of a device's callbacks is like from its second callback on.
#[derive(Debug, PartialEq, Eq)]
struct CallbackThread {
    /// Debug builds panic when it logs.
    marked: bool,
    realtime: bool,
    refusals: u64,
}

fn callback_thread_of(device: &cpal::Device) -> CallbackThread {
    let xruns = XrunCounters::default();
    let stream_config = cpal::StreamConfig {
        channels: CHANNELS as cpal::ChannelCount,
        sample_rate: SAMPLE_RATE,
        buffer_size: cpal::BufferSize::Default,
    };
    let (seen, thread_seen) = mpsc::channel();
    let mut callbacks = 0;

    let stream = build_output_stream::<f32>(
        device,
        stream_config,
        Duration::from_secs(1),
        &xruns,
        move |_, _| {
            callbacks += 1;
            if callbacks == 2 {
                assert_no_alloc::permit_alloc(|| {
                    seen.send((logging::is_realtime_thread(), has_realtime_priority()))
                        .unwrap();
                });
            }
        },
        |_| (),
    )
    .unwrap();
    let (marked, realtime) = thread_seen.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(stream);

    assert_eq!(xruns.realtime_violations(), 0);
    CallbackThread {
        marked,
        realtime,
        refusals: xruns.device_realtime_refusals(),
    }
}

/// Whether the kernel runs this thread as `SCHED_FIFO` or `SCHED_RR`.
fn has_realtime_priority() -> bool {
    // Policy is field 41. The fields after the name of the thread start with number 3.
    let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap_or_default();
    stat.rsplit(") ")
        .next()
        .and_then(|fields| fields.split(' ').nth(41 - 3))
        .is_some_and(|policy| ["1", "2"].contains(&policy))
}

#[test]
fn a_device_that_gets_no_real_time_priority_is_counted_and_its_callbacks_go_on() {
    let thread = callback_thread_of(&silent_device("refused"));

    assert_eq!(
        thread,
        CallbackThread {
            marked: true,
            realtime: false,
            refusals: 1,
        }
    );
}

#[test]
#[cfg(target_os = "linux")]
fn a_plughw_card_asks_for_real_time_priority_in_its_first_callback() {
    let device = silent_device_on(cpal::HostId::Alsa, "plughw:CARD=Test,DEV=0");

    let thread = callback_thread_of(&device);

    // Whether rtkit grants it depends on the machine.
    assert!(thread.marked);
    assert_eq!(thread.refusals, u64::from(!thread.realtime));
}

#[test]
#[cfg(target_os = "linux")]
fn cpal_asks_for_a_raw_card_so_the_callback_does_not() {
    let thread = callback_thread_of(&silent_device_on(cpal::HostId::Alsa, "hw:CARD=Test,DEV=0"));

    assert_eq!(
        thread,
        CallbackThread {
            marked: true,
            realtime: false,
            refusals: 0,
        }
    );
}

#[test]
#[cfg(target_os = "linux")]
fn the_thread_that_talks_to_pulseaudio_may_log_and_stays_at_normal_priority() {
    let thread = callback_thread_of(&silent_device_on(cpal::HostId::PulseAudio, "sink"));

    assert_eq!(
        thread,
        CallbackThread {
            marked: false,
            realtime: false,
            refusals: 0,
        }
    );
}

/// An engine that plays decks on a silent device, and says on which thread each of its graphs is
/// freed.
struct Studio {
    engine: Engine,
    sink: OutputSink,
    clock: Arc<ClockState>,
    choice: ClockChoice,
    /// Devices that follow the clock.
    follower: OutputSink,
    inputs: Inputs,
    input: InputPort,
    master: MasterHandle,
    decks: Vec<(u32, Deck, PlayerHandle)>,
    added_decks: u32,
    freed: Sender<String>,
}

impl Studio {
    fn new(freed: Sender<String>) -> Self {
        let clock = ClockState::new();
        let (levels, _meters_side) = level_ring(1);
        let engine_clock = Backend::Device.clock(Arc::clone(&clock));
        let choice = engine_clock.choice();
        let engine =
            Engine::start_without_output_ring(constant_graph(0.0), engine_clock, levels).unwrap();
        let sink = engine
            .output_sinks()
            .take(Backend::Device, Arc::clone(&clock))
            .unwrap();
        let follower = engine
            .output_sinks()
            .take(Backend::Device, ClockState::new())
            .unwrap();
        let inputs = engine.inputs();
        Self {
            engine,
            sink,
            clock,
            choice,
            follower,
            input: inputs.port(),
            inputs,
            master: MasterHandle::default(),
            decks: Vec::new(),
            added_decks: 0,
            freed,
        }
    }

    fn send_graph(&mut self, tap: Option<&TapHandle>) {
        let mut builder = GraphBuilder::new();
        builder.add(FreedOn(self.freed.clone()));
        let bus = add_master_bus(&mut builder, &self.master);
        for (stable_id, _, player) in &self.decks {
            let node = builder.add_metered(*stable_id, player.node());
            builder.connect(node, bus.input);
        }
        let input = builder.add(self.input.source().node());
        builder.connect(input, bus.input);
        for sink in [&self.sink, &self.follower] {
            builder.send(bus.output, sink.number(), &ParameterHandle::new(1.0), true);
        }
        if let Some(tap) = tap {
            builder.tap(bus.output, tap);
        }
        self.engine.send_graph(builder.compile(bus.output).unwrap());
        self.wait_for_the_next_blocks();
    }

    fn wait_for_the_next_blocks(&self) {
        wait_for_blocks(&self.engine, self.engine.stats().blocks + 3);
    }

    fn wait_for_the_device(&self) {
        let clock = self.choice.chosen();
        let deadline = Instant::now() + Duration::from_secs(5);
        while clock.source() != ClockSource::Device
            || clock.frames_consumed() < 4 * BLOCK_FRAMES as u64
        {
            assert!(Instant::now() < deadline, "the engine never followed it");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn add_playing_deck(&mut self, song: &Path) {
        let (deck, output) = new_deck();
        let player = PlayerHandle::new(output);
        self.added_decks += 1;
        self.decks.push((self.added_decks, deck, player));
        self.send_graph(None);
        self.load_and_play(self.decks.len() - 1, song);
    }

    fn load_and_play(&self, deck_index: usize, song: &Path) {
        let (_, deck, player) = &self.decks[deck_index];
        deck.load(song);
        loop {
            match deck.events().recv_timeout(Duration::from_secs(5)).unwrap() {
                DeckEvent::Loaded { .. } => break,
                DeckEvent::Seeked { .. } => {}
                event => panic!("{event:?}"),
            }
        }
        player.play();
    }

    /// Removes the oldest deck while it plays. Its graph is then the last one to hold its audio.
    fn remove_playing_deck(&mut self) {
        let (_, deck, player) = self.decks.remove(0);
        assert!(player.is_playing());
        player.close();
        self.wait_for_the_next_blocks();
        assert!(player.is_closed());
        drop((deck, player));
        self.send_graph(None);
    }
}

#[test]
fn no_real_time_thread_allocates_or_frees_while_everything_changes_during_playback() {
    let directory = tempfile::tempdir().unwrap();
    let song = ramp_song(directory.path(), 20 * SAMPLE_RATE);
    let (freed, freed_on) = mpsc::channel();
    let mut studio = Studio::new(freed);
    let stats = studio.engine.stats_handle();
    let mut scheduler = studio.engine.scheduler().unwrap();
    for _ in 0..3 {
        studio.add_playing_deck(&song);
    }

    for name in ["first", "second", "third", "fourth", "fifth", "sixth"] {
        studio.sink.play_on(silent_device(name));
        studio.wait_for_the_device();
        studio.follower.play_on(silent_device("follower"));
        drop(studio.input.stop());
        let microphone = microphone("microphone", 2, 44_100);
        let microphone = studio.inputs.open(microphone.into(), 128).unwrap();
        studio.input.start(microphone);
        studio.wait_for_the_next_blocks();
        let device = studio.input.device().unwrap();
        studio.choice.choose(device.clock());
        studio.wait_for_the_device();
        studio.wait_for_the_next_blocks();
        studio.choice.choose(&studio.clock);
        studio.wait_for_the_device();
        studio.remove_playing_deck();
        studio.add_playing_deck(&song);

        // An encoder that starts, falls behind and stops.
        let (tap, encoder) = tap_ring(1);
        studio.send_graph(Some(&tap));
        assert!(encoder.dropped_blocks() > 0);
        drop((tap, encoder));
        studio.send_graph(None);

        let (_, deck, player) = &studio.decks[1];
        player.set_volume(0.5);
        deck.seek(Duration::from_secs(1), SeekMode::Exact);
        player.fade_out(Duration::from_millis(5));
        studio.wait_for_the_next_blocks();
        player.play();
        studio.wait_for_the_next_blocks();
        let next_frame = scheduler.next_frame();
        for (frame, fade) in [(next_frame + 300, 5), (next_frame + 700, 0)] {
            let fade = Duration::from_millis(fade);
            scheduler.stop_at(player, frame, fade).unwrap();
            scheduler.play_at(player, frame + 200).unwrap();
        }
        let cancelled = scheduler.play_at(player, next_frame + 1_000).unwrap();
        scheduler.cancel(cancelled);
        studio.wait_for_the_next_blocks();
        player.stop();
        deck.unload();
        studio.wait_for_the_next_blocks();
        studio.load_and_play(1, &song);
    }
    studio.sink.close();
    studio.sink.play_on(silent_device("last"));
    studio.wait_for_the_device();
    drop(studio.engine);
    drop(studio.sink);
    drop(studio.follower);
    drop(studio.input);

    let stats = stats.snapshot();
    assert_eq!(stats.realtime_violations, 0);
    // The devices are faster than real time, and more so than the clock.
    assert!(stats.device_underruns > 0);
    assert_eq!(stats.full_collector_queues, 0);
    assert!(stats.device_backend_errors > 0, "no error callback ran");
    // Each of the devices was refused before its stream was live: seven that were the clock from the
    // start, six that followed and six microphones.
    assert_eq!(stats.device_realtime_refusals, 19);
    drop(studio.freed);
    let threads: Vec<String> = freed_on.iter().collect();
    assert!(threads.len() > 20, "{threads:?}");
    for thread in &threads {
        assert_ne!(thread, "streamline-render");
        assert_ne!(thread, DEVICE_THREAD);
    }
}
