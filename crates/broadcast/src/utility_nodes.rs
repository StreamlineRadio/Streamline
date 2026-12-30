//! The nodes that the user puts between others: what the routing of a layout says of one, on the
//! node that the engine plays.

use std::time::Duration;

use streamline_audio::agc::AgcHandle;
use streamline_audio::delay::DelayHandle;
use streamline_audio::ducker::DuckerHandle;
use streamline_audio::eq::{Band, EqHandle};
use streamline_audio::graph::{GraphBuilder, NodeId};
use streamline_audio::utility::{GainHandle, add_meter};
use streamline_core::routing::UtilityParams;

/// Longer than any time that a node takes. The nodes clamp it further.
const LONGEST_MS: f32 = 60_000.0;

/// The control side of a node. It stays for as long as the node is in the routing, so what the node
/// does goes on in every graph.
pub(crate) enum UtilityControl {
    Gain(GainHandle),
    /// The stable id of its meter.
    Meter(u32),
    Eq(EqHandle),
    Delay(DelayHandle),
    Ducker(DuckerHandle),
    Agc(AgcHandle),
}

impl UtilityControl {
    /// It starts at these params, without a ramp to them. A meter takes a stable id.
    pub(crate) fn new(params: &UtilityParams, stable_id: impl FnOnce() -> u32) -> Self {
        let control = match params {
            UtilityParams::Gain { .. } => Self::Gain(GainHandle::default()),
            UtilityParams::Meter {} => Self::Meter(stable_id()),
            UtilityParams::Eq { .. } => Self::Eq(EqHandle::default()),
            UtilityParams::Delay { .. } => Self::Delay(DelayHandle::default()),
            UtilityParams::Ducker { .. } => Self::Ducker(DuckerHandle::default()),
            UtilityParams::Agc { .. } => Self::Agc(AgcHandle::default()),
        };
        control.set(params);
        control
    }

    /// Sets the node to these params while it plays. False when they are of another kind of node.
    pub(crate) fn set(&self, params: &UtilityParams) -> bool {
        match (self, params) {
            (Self::Gain(gain), UtilityParams::Gain { gain_db }) => {
                gain.set_gain_db(gain_db.unwrap_or(f32::NEG_INFINITY));
            }
            (Self::Meter(_), UtilityParams::Meter {}) => {}
            (
                Self::Eq(eq),
                UtilityParams::Eq {
                    low_db,
                    mid_db,
                    high_db,
                },
            ) => {
                eq.set_gain_db(Band::Low, *low_db);
                eq.set_gain_db(Band::Mid, *mid_db);
                eq.set_gain_db(Band::High, *high_db);
            }
            (Self::Delay(delay), UtilityParams::Delay { time_ms, feedback }) => {
                delay.set_time(milliseconds(*time_ms));
                delay.set_feedback(*feedback);
            }
            (
                Self::Ducker(ducker),
                UtilityParams::Ducker {
                    threshold_db,
                    depth_db,
                    attack_ms,
                    hold_ms,
                    release_ms,
                },
            ) => {
                ducker.set_threshold_db(*threshold_db);
                ducker.set_depth_db(*depth_db);
                ducker.set_attack(milliseconds(*attack_ms));
                ducker.set_hold(milliseconds(*hold_ms));
                ducker.set_release(milliseconds(*release_ms));
            }
            (
                Self::Agc(agc),
                UtilityParams::Agc {
                    target_db,
                    attack_ms,
                    release_ms,
                    max_gain_db,
                    gate_db,
                },
            ) => {
                agc.set_target_db(*target_db);
                agc.set_attack(milliseconds(*attack_ms));
                agc.set_release(milliseconds(*release_ms));
                agc.set_max_gain_db(*max_gain_db);
                agc.set_gate_db(*gate_db);
            }
            _ => return false,
        }
        true
    }

    /// Puts the node in a graph. Do it once per graph.
    pub(crate) fn add_to(&self, builder: &mut GraphBuilder) -> NodeId {
        match self {
            Self::Gain(gain) => builder.add(gain.node()),
            Self::Meter(stable_id) => add_meter(builder, *stable_id),
            Self::Eq(eq) => builder.add(eq.node()),
            Self::Delay(delay) => builder.add(delay.node()),
            Self::Ducker(ducker) => builder.add(ducker.node()),
            Self::Agc(agc) => builder.add(agc.node()),
        }
    }
}

fn milliseconds(ms: f32) -> Duration {
    Duration::from_secs_f32(ms.clamp(0.0, LONGEST_MS) / 1000.0)
}

#[cfg(test)]
mod tests {
    use streamline_audio::graph::Node;
    use streamline_audio::scheduler::timeline;
    use streamline_audio::xruns::XrunCounters;
    use streamline_audio::{BLOCK_FRAMES, Block, SAMPLE_RATE};

    use super::*;

    /// Plays what it gives for each frame, on both channels.
    struct Signal<F> {
        sample: F,
        frame: usize,
    }

    impl<F: Fn(usize) -> f32 + Send> Node for Signal<F> {
        fn input_count(&self) -> usize {
            0
        }

        fn process(&mut self, _inputs: &[Block], output: &mut Block) {
            for frame in 0..BLOCK_FRAMES {
                let sample = (self.sample)(self.frame + frame);
                output
                    .iter_mut()
                    .for_each(|channel| channel[frame] = sample);
            }
            self.frame += BLOCK_FRAMES;
        }
    }

    /// The left channel of what comes out of a node with these params.
    fn play(
        params: &UtilityParams,
        seconds: f32,
        sample: impl Fn(usize) -> f32 + Send + 'static,
    ) -> Vec<f32> {
        let control = UtilityControl::new(params, || 1);
        let mut builder = GraphBuilder::new();
        let source = builder.add(Signal { sample, frame: 0 });
        let node = control.add_to(&mut builder);
        builder.connect(source, node);
        let output = builder.add(GainHandle::default().node());
        builder.connect(node, output);
        let mut graph = builder.compile(output).unwrap();
        let mut timeline = timeline(&XrunCounters::default()).1;
        let blocks = (seconds * SAMPLE_RATE as f32) as usize / BLOCK_FRAMES;
        (0..=blocks)
            .flat_map(|_| {
                timeline.render(&mut graph);
                graph.output()[0]
            })
            .collect()
    }

    #[track_caller]
    fn assert_ends_at(played: &[f32], expected: f32) {
        let last = played.last().unwrap().abs();
        assert!(
            (last / expected - 1.0).abs() < 0.02,
            "{last}, not {expected}"
        );
    }

    #[test]
    fn a_gain_and_a_meter_play_from_the_first_frame_on_as_they_are_set() {
        let half = UtilityParams::Gain {
            gain_db: Some(-6.0206),
        };
        assert!(
            play(&half, 0.1, |_| 0.5)
                .iter()
                .all(|it| (it - 0.25).abs() < 1e-5)
        );
        let silence = UtilityParams::Gain { gain_db: None };
        assert!(play(&silence, 0.1, |_| 0.5).iter().all(|it| *it == 0.0));
        assert!(
            play(&UtilityParams::Meter {}, 0.1, |_| 0.5)
                .iter()
                .all(|it| *it == 0.5)
        );
    }

    #[test]
    fn each_band_of_an_eq_gets_its_own_gain() {
        let eq = UtilityParams::Eq {
            low_db: -20.0,
            mid_db: 6.0,
            high_db: -12.0,
        };
        let loudest = |played: Vec<f32>| {
            let end = played[played.len() / 2..].iter();
            end.fold(0.0_f32, |loudest, sample| loudest.max(sample.abs()))
        };
        let tone = |hertz: f32| {
            move |frame: usize| {
                let turns = hertz * frame as f32 / SAMPLE_RATE as f32;
                0.25 * (turns * std::f32::consts::TAU).sin()
            }
        };

        for (hertz, gain) in [(5.0, 0.1), (1_000.0, 2.0), (23_000.0, 0.25)] {
            let heard = loudest(play(&eq, 1.0, tone(hertz))) / 0.25;
            assert!(
                (heard / gain - 1.0).abs() < 0.1,
                "{hertz} Hz: {heard}, not {gain}"
            );
        }
    }

    #[test]
    fn a_delay_repeats_after_its_time_and_as_loud_as_its_feedback() {
        let delay = UtilityParams::Delay {
            time_ms: 10.0,
            feedback: 0.5,
        };

        let played = play(&delay, 0.03, |frame| if frame == 0 { 1.0 } else { 0.0 });

        let heard = played.iter().enumerate().filter(|(_, it)| it.abs() > 1e-3);
        let [first, second, ..] = heard.collect::<Vec<_>>()[..] else {
            panic!("it repeats nothing");
        };
        assert_eq!(second.0 - first.0, 480);
        assert!(
            (second.1 / first.1 - 0.5).abs() < 1e-3,
            "{first:?} {second:?}"
        );
    }

    #[test]
    fn an_agc_goes_to_its_target_within_its_limits_in_its_own_time() {
        let agc = |target_db, attack_ms, release_ms, max_gain_db, gate_db| UtilityParams::Agc {
            target_db,
            attack_ms,
            release_ms,
            max_gain_db,
            gate_db,
        };
        let (loud, quiet) = (|_| 0.25, |_| 0.01);

        assert_ends_at(
            &play(&agc(-18.0618, 50.0, 30_000.0, 12.0, -70.0), 2.0, loud),
            0.125,
        );
        assert_ends_at(
            &play(&agc(-6.0, 10_000.0, 100.0, 6.0206, -70.0), 2.0, quiet),
            0.02,
        );
        assert_ends_at(
            &play(&agc(-6.0, 10_000.0, 100.0, 6.0206, -20.0), 2.0, quiet),
            0.01,
        );
    }

    #[test]
    fn a_node_takes_new_params_of_its_own_kind_only() {
        let gain = UtilityControl::new(&UtilityParams::Gain { gain_db: None }, || 1);

        assert!(gain.set(&UtilityParams::Gain { gain_db: Some(3.0) }));
        assert!(!gain.set(&UtilityParams::Meter {}));
    }

    #[test]
    fn a_time_that_no_node_takes_is_as_long_as_it_can_be() {
        for ms in [f32::INFINITY, f32::MAX] {
            assert_eq!(milliseconds(ms), Duration::from_secs(60));
        }
        assert_eq!(milliseconds(-1.0), Duration::ZERO);
    }
}
