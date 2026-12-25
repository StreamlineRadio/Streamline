//! Which of the plugins that are loaded can run together, by the interfaces that they bring and
//! require.
//!
//! Two plugins of one maker can bring the same interface, and they don't have to have the same
//! version of it. As long as one only [grew](Description::check_growth_from) from the other they
//! run together, and the larger one counts. Otherwise the plugin that was installed first runs.
//! A plugin that can't run itself is in nobody's way, and nobody can use what it brings.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use streamline_plugin_api::InterfaceId;

use crate::Description;

/// Why a plugin can't run while the others are as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Obstacle {
    /// A plugin that runs has another idea of an interface.
    Clash {
        interface: InterfaceId,
        other_module: String,
        /// What is different.
        problem: String,
    },
    /// No plugin that can run brings an interface that it requires, or it is one of a newer app.
    Missing { interface: InterfaceId },
    /// It depends on a plugin that is still being loaded.
    Undecided,
}

/// What a plugin brings and needs.
pub(crate) struct LoadedPlugin<'a> {
    pub module_id: &'a str,
    pub brings: &'a [Arc<Description>],
    pub requires: &'a [InterfaceId],
    /// Whether another plugin that can bring the same is still being loaded.
    pub waits_for_its_maker: bool,
}

#[derive(Default)]
pub(crate) struct Offers {
    /// The largest description of every interface that a plugin which can run brings.
    pub interfaces: HashMap<InterfaceId, Arc<Description>>,
    /// By module id.
    pub obstacles: HashMap<String, Obstacle>,
}

/// How many plugins are tried for what one plugin needs. Without a limit the time could double with
/// every plugin that is installed.
const MAX_TRIES: usize = 100;

impl Offers {
    /// When all plugins are loaded. They are in the order in which they were installed, and each
    /// gets what it needs from those that are left. So one that can't run changes nothing for the
    /// others.
    pub(crate) fn settle(
        plugins: &[LoadedPlugin<'_>],
        app_has: impl Fn(&InterfaceId) -> bool,
    ) -> Self {
        let comparisons = Comparisons::default();
        let mut running = Group::new(&comparisons);
        // One that comes later can have a larger description, with which two fit that didn't.
        loop {
            let count = running.plugins.len();
            for plugin in plugins {
                let mut tries = MAX_TRIES;
                if !running.has(plugin)
                    && let Some(more) = running.with(plugin, plugins, &app_has, &mut tries)
                {
                    running = more;
                }
            }
            if running.plugins.len() == count {
                break;
            }
        }

        let obstacle = |plugin: &LoadedPlugin<'_>| {
            if let Some(interface) = running.missing(plugin, &app_has) {
                return Some(Obstacle::Missing {
                    interface: interface.clone(),
                });
            }
            let (new, other_module, known) = running.clash(plugin)?;
            Some(Obstacle::Clash {
                interface: new.interface().clone(),
                other_module: other_module.to_owned(),
                problem: new.check_growth_from(known).err()?,
            })
        };
        Offers {
            obstacles: plugins
                .iter()
                .filter(|plugin| !running.has(plugin))
                .filter_map(|plugin| Some((plugin.module_id.to_owned(), obstacle(plugin)?)))
                .collect(),
            interfaces: running.descriptions(),
        }
    }

    /// While others are being loaded. What one of those brings can change all that is not certain
    /// yet, so only a plugin that runs in any case has no obstacle, and nothing is final for the
    /// rest. `before` is what there was until now: the instances that stay go by that.
    pub(crate) fn settle_for_now(
        plugins: &[LoadedPlugin<'_>],
        app_has: impl Fn(&InterfaceId) -> bool,
        before: &HashMap<InterfaceId, Arc<Description>>,
    ) -> Self {
        let comparisons = Comparisons::default();
        let mut certain: Vec<_> = plugins
            .iter()
            .filter(|plugin| !plugin.waits_for_its_maker)
            .filter(|plugin| !plugins.iter().any(|it| comparisons.clash(it, plugin)))
            .collect();
        let running = loop {
            let mut group = Group::new(&comparisons);
            for plugin in &certain {
                group.add(plugin);
            }
            certain.retain(|plugin| group.missing(plugin, &app_has).is_none());
            if certain.len() == group.plugins.len() {
                break group;
            }
        };

        let mut interfaces = running.descriptions();
        for (interface, known) in before {
            if interfaces
                .get(interface)
                .is_none_or(|new| comparisons.grew(known, new))
            {
                interfaces.insert(interface.clone(), Arc::clone(known));
            }
        }
        Offers {
            obstacles: plugins
                .iter()
                .filter(|plugin| !running.has(plugin))
                .map(|plugin| (plugin.module_id.to_owned(), Obstacle::Undecided))
                .collect(),
            interfaces,
        }
    }
}

/// Which descriptions grew from which. They can be large, and the same two come up many times.
#[derive(Default)]
struct Comparisons(RefCell<HashMap<[*const Description; 2], bool>>);

impl Comparisons {
    fn grew(&self, new: &Arc<Description>, old: &Arc<Description>) -> bool {
        *self
            .0
            .borrow_mut()
            .entry([Arc::as_ptr(new), Arc::as_ptr(old)])
            .or_insert_with(|| new.check_growth_from(old).is_ok())
    }

    fn clash(&self, one: &LoadedPlugin<'_>, other: &LoadedPlugin<'_>) -> bool {
        one.brings.iter().any(|new| {
            other.brings.iter().any(|known| {
                new.interface() == known.interface()
                    && !self.grew(new, known)
                    && !self.grew(known, new)
            })
        })
    }
}

/// Plugins that don't clash, with the largest description of every interface and the plugin that
/// has it.
#[derive(Clone)]
struct Group<'a> {
    plugins: Vec<&'a LoadedPlugin<'a>>,
    interfaces: HashMap<&'a InterfaceId, (&'a str, &'a Arc<Description>)>,
    comparisons: &'a Comparisons,
}

impl<'a> Group<'a> {
    fn new(comparisons: &'a Comparisons) -> Self {
        Group {
            plugins: Vec::new(),
            interfaces: HashMap::new(),
            comparisons,
        }
    }

    /// The group with this plugin and those that bring what it needs. Each has to fit those before
    /// it, so it doesn't find two that only fit when both are there.
    fn with(
        &self,
        plugin: &'a LoadedPlugin<'a>,
        all: &'a [LoadedPlugin<'a>],
        app_has: &impl Fn(&InterfaceId) -> bool,
        tries: &mut usize,
    ) -> Option<Self> {
        *tries = tries.checked_sub(1)?;
        if self.clash(plugin).is_some() {
            return None;
        }
        let mut group = self.clone();
        group.add(plugin);
        let Some(needed) = group
            .plugins
            .iter()
            .find_map(|it| group.missing(it, app_has))
        else {
            return Some(group);
        };
        all.iter()
            .filter(|other| other.brings.iter().any(|it| it.interface() == needed))
            .find_map(|other| group.with(other, all, app_has, tries))
    }

    /// What the plugin needs and nobody here has. One of the app comes first, because no plugin can
    /// ever bring that.
    fn missing<'b>(
        &self,
        plugin: &LoadedPlugin<'b>,
        app_has: &impl Fn(&InterfaceId) -> bool,
    ) -> Option<&'b InterfaceId> {
        let is_brought = |interface: &InterfaceId| {
            self.interfaces.contains_key(interface)
                || plugin.brings.iter().any(|it| it.interface() == interface)
        };
        plugin
            .requires
            .iter()
            .filter(|interface| !app_has(interface) && !is_brought(interface))
            .min_by_key(|interface| !interface.is_of_the_app())
    }

    fn has(&self, plugin: &LoadedPlugin<'_>) -> bool {
        self.plugins
            .iter()
            .any(|it| it.module_id == plugin.module_id)
    }

    fn add(&mut self, plugin: &'a LoadedPlugin<'a>) {
        self.plugins.push(plugin);
        for new in plugin.brings {
            let is_larger = self
                .interfaces
                .get(new.interface())
                .is_none_or(|(_, known)| !self.comparisons.grew(known, new));
            if is_larger {
                self.interfaces
                    .insert(new.interface(), (plugin.module_id, new));
            }
        }
    }

    /// The first description of the plugin that doesn't fit, the plugin that has the known one, and
    /// that one.
    fn clash<'b>(
        &self,
        plugin: &LoadedPlugin<'b>,
    ) -> Option<(&'b Arc<Description>, &'a str, &'a Arc<Description>)> {
        plugin.brings.iter().find_map(|new| {
            let (other_module, known) = self.interfaces.get(new.interface())?;
            let fits = self.comparisons.grew(new, known) || self.comparisons.grew(known, new);
            (!fits).then_some((new, *other_module, *known))
        })
    }

    fn descriptions(&self) -> HashMap<InterfaceId, Arc<Description>> {
        self.interfaces
            .iter()
            .map(|(interface, (_, description))| ((*interface).clone(), Arc::clone(description)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::payload::TypeReader;

    /// A description of `com.alice:<name>@1` with these fields.
    fn description(name: &str, fields: &str) -> Arc<Description> {
        let text = format!(
            "package com-alice:{name}@1.0.0; interface state {{ record fields {{ {fields} }} }}"
        );
        let module = "com.alice.x".parse().unwrap();
        Arc::new(Description::read("it.wit", &text, &module, &mut TypeReader::new()).unwrap())
    }

    fn interface(name: &str) -> InterfaceId {
        name.parse().unwrap()
    }

    /// Its id, what it brings and what it requires.
    type TestPlugin<'a> = (&'a str, &'a [Arc<Description>], &'a [InterfaceId]);

    fn settle(plugins: &[TestPlugin<'_>]) -> Offers {
        settle_when(plugins, true)
    }

    fn settle_when(plugins: &[TestPlugin<'_>], is_complete: bool) -> Offers {
        let plugins: Vec<_> = plugins
            .iter()
            .map(|(module_id, brings, requires)| LoadedPlugin {
                module_id,
                brings,
                requires,
                waits_for_its_maker: false,
            })
            .collect();
        let is_of_the_app = |interface: &InterfaceId| interface.is_of_the_app();
        if is_complete {
            Offers::settle(&plugins, is_of_the_app)
        } else {
            Offers::settle_for_now(&plugins, is_of_the_app, &HashMap::new())
        }
    }

    #[test]
    fn plugins_with_descriptions_that_grew_run_together_and_the_largest_counts() {
        let small = description("songs", "a: bool");
        let large = description("songs", "a: bool, b: u8");
        let songs = interface("com.alice:songs@1");

        for order in [[&small, &large], [&large, &small]] {
            let [first, second] = order.map(|it| [Arc::clone(it)]);
            let offers = settle(&[("first", &first, &[]), ("second", &second, &[])]);

            assert_eq!(offers.obstacles, HashMap::new());
            assert!(Arc::ptr_eq(&offers.interfaces[&songs], &large));
        }
    }

    #[test]
    fn of_two_that_clash_the_first_one_runs() {
        let known = description("songs", "a: bool, b: u8");
        let other = [description("songs", "a: bool, c: u8")];
        let only_here = [
            description("songs", "a: string"),
            description("queue", "a: bool"),
        ];

        let offers = settle(&[
            ("first", &[description("songs", "a: bool")], &[]),
            ("larger", &[Arc::clone(&known)], &[]),
            ("other", &other, &[]),
            ("other-type", &only_here, &[]),
            ("stranger", &[], &[]),
        ]);

        let clash = |problem: &str| Obstacle::Clash {
            interface: interface("com.alice:songs@1"),
            other_module: "larger".to_owned(),
            problem: problem.to_owned(),
        };
        assert_eq!(
            offers.obstacles,
            HashMap::from([
                ("other".to_owned(), clash("the field `b` is gone")),
                (
                    "other-type".to_owned(),
                    clash("the field `a` has another type")
                ),
            ])
        );
        assert_eq!(
            offers.interfaces.len(),
            1,
            "nothing of the one that clashes"
        );
        assert!(Arc::ptr_eq(
            &offers.interfaces[&interface("com.alice:songs@1")],
            &known
        ));
    }

    #[test]
    fn a_plugin_needs_a_plugin_that_brings_what_it_requires() {
        let songs = [description("songs", "a: bool")];
        let needs = [
            interface("streamline:deck@1"),
            interface("com.alice:songs@1"),
        ];
        let missing = |name: &str| {
            let interface = interface(name);
            HashMap::from([("wall".to_owned(), Obstacle::Missing { interface })])
        };

        let without = settle(&[("wall", &[], &needs)]);
        let with = settle(&[("wall", &[], &needs), ("songs", &songs, &[])]);
        let of_itself = settle(&[("wall", &songs, &needs)]);
        let of_another_version = settle(&[
            ("wall", &[], &[interface("com.alice:songs@2")]),
            ("songs", &songs, &[]),
        ]);

        assert_eq!(without.obstacles, missing("com.alice:songs@1"));
        assert_eq!(with.obstacles, HashMap::new());
        assert_eq!(of_itself.obstacles, HashMap::new());
        assert_eq!(of_another_version.obstacles, missing("com.alice:songs@2"));
    }

    #[test]
    fn a_plugin_that_cannot_run_offers_nothing_to_others() {
        let songs = [description("songs", "a: bool")];
        let other_songs = [description("songs", "a: string")];
        let queue = [description("queue", "a: bool")];
        let needs = |name: &str| [interface(name)];
        let missing = |name: &str| Obstacle::Missing {
            interface: interface(name),
        };

        // The wall needs the queue, and that needs the songs.
        let chain = settle(&[
            ("wall", &[], &needs("com.alice:queue@1")),
            ("queue", &queue, &needs("com.alice:songs@1")),
        ]);
        let with_songs = settle(&[
            ("wall", &[], &needs("com.alice:queue@1")),
            ("queue", &queue, &needs("com.alice:songs@1")),
            ("songs", &songs, &[]),
        ]);
        let two_that_need_each_other = settle(&[
            ("songs", &songs, &needs("com.alice:queue@1")),
            ("queue", &queue, &needs("com.alice:songs@1")),
        ]);
        let both = [Arc::clone(&other_songs[0]), Arc::clone(&queue[0])];
        let of_one_that_clashes = settle(&[
            ("songs", &songs, &[]),
            ("both", &both, &[]),
            ("wall", &[], &needs("com.alice:queue@1")),
        ]);

        assert_eq!(
            chain.obstacles,
            HashMap::from([
                ("wall".to_owned(), missing("com.alice:queue@1")),
                ("queue".to_owned(), missing("com.alice:songs@1")),
            ])
        );
        assert_eq!(with_songs.obstacles, HashMap::new());
        assert_eq!(two_that_need_each_other.obstacles, HashMap::new());
        assert_eq!(
            of_one_that_clashes.obstacles["wall"],
            missing("com.alice:queue@1")
        );
    }

    #[test]
    fn a_plugin_that_cannot_run_keeps_no_other_from_running() {
        let songs = [description("songs", "a: bool")];
        let other = [
            description("songs", "a: string"),
            description("queue", "a: bool"),
        ];
        let nowhere = [interface("com.alice:nowhere@1")];
        let queue = [interface("com.alice:queue@1")];

        // The wall needs what only runs because the first one doesn't.
        let offers = settle(&[
            ("first", &songs, &nowhere),
            ("wall", &[], &queue),
            ("other", &other, &[]),
        ]);

        assert_eq!(
            offers.obstacles,
            HashMap::from([(
                "first".to_owned(),
                Obstacle::Missing {
                    interface: interface("com.alice:nowhere@1")
                }
            )])
        );
        assert!(Arc::ptr_eq(
            &offers.interfaces[&interface("com.alice:songs@1")],
            &other[0]
        ));
    }

    /// The first one needs the queue, and only the one that it clashes with has that.
    #[test]
    fn a_plugin_that_needs_the_one_it_clashes_with_stays_out_of_the_way() {
        let songs = [description("songs", "a: bool")];
        let other = [
            description("songs", "a: string"),
            description("queue", "a: bool"),
        ];
        let queue = [interface("com.alice:queue@1")];

        let offers = settle(&[
            ("first", &songs, &queue),
            ("wall", &[], &queue),
            ("other", &other, &[]),
        ]);

        assert_eq!(offers.obstacles.len(), 1);
        assert!(matches!(
            &offers.obstacles["first"],
            Obstacle::Clash { other_module, .. } if other_module == "other"
        ));
    }

    #[test]
    fn what_the_first_one_needs_goes_before_one_that_was_installed_later() {
        let songs = [description("songs", "a: bool")];
        let other = [
            description("songs", "a: string"),
            description("queue", "a: bool"),
        ];

        let offers = settle(&[
            ("wall", &[], &[interface("com.alice:queue@1")]),
            ("songs", &songs, &[]),
            ("other", &other, &[]),
        ]);

        assert_eq!(offers.obstacles.len(), 1);
        assert!(matches!(
            &offers.obstacles["songs"],
            Obstacle::Clash { other_module, .. } if other_module == "other"
        ));
    }

    #[test]
    fn plugins_that_need_each_other_run_without_one_that_cannot() {
        let first = [description("songs", "a: bool")];
        let songs = [
            description("songs", "a: string"),
            description("extra", "a: bool"),
        ];
        let queue = [description("queue", "a: bool")];

        let offers = settle(&[
            ("first", &first, &[interface("com.alice:nowhere@1")]),
            ("songs", &songs, &[interface("com.alice:queue@1")]),
            ("queue", &queue, &[interface("com.alice:extra@1")]),
        ]);

        assert_eq!(
            offers.obstacles,
            HashMap::from([(
                "first".to_owned(),
                Obstacle::Missing {
                    interface: interface("com.alice:nowhere@1")
                }
            )])
        );
    }

    #[test]
    fn a_plugin_waits_for_the_others_of_its_maker() {
        let songs = [description("songs", "a: bool")];
        let plugins = [
            ("com.alice.songs", &songs[..], true),
            ("com.bob.wall", &[], false),
        ]
        .map(|(module_id, brings, waits_for_its_maker)| LoadedPlugin {
            module_id,
            brings,
            requires: &[],
            waits_for_its_maker,
        });

        let offers = Offers::settle_for_now(&plugins, InterfaceId::is_of_the_app, &HashMap::new());

        assert_eq!(
            offers.obstacles,
            HashMap::from([("com.alice.songs".to_owned(), Obstacle::Undecided)])
        );
    }

    /// No plugin can bring that one, so it comes before what may still be installed.
    #[test]
    fn an_interface_of_a_newer_app_is_the_first_that_is_missing() {
        let needs = [
            "com.alice:songs@1",
            "streamline:deck@2",
            "streamline:deck@1",
        ]
        .map(interface);
        let plugins = [LoadedPlugin {
            module_id: "wall",
            brings: &[],
            requires: &needs,
            waits_for_its_maker: false,
        }];

        let offers = Offers::settle(&plugins, |it| *it == needs[2]);

        assert_eq!(
            offers.obstacles,
            HashMap::from([(
                "wall".to_owned(),
                Obstacle::Missing {
                    interface: needs[1].clone()
                }
            )])
        );
    }

    /// The queue has another idea of `x` than the first one, which misses something.
    #[test]
    fn a_plugin_that_cannot_run_costs_no_other_its_place() {
        let cannot_run = [description("x", "a: bool")];
        let songs = [description("songs", "a: bool")];
        let queue = [
            description("x", "a: string"),
            description("queue", "a: bool"),
        ];
        let newer_songs = [description("songs", "a: string")];

        let offers = settle(&[
            ("first", &cannot_run, &[interface("com.alice:nowhere@1")]),
            ("songs", &songs, &[interface("com.alice:queue@1")]),
            ("queue", &queue, &[]),
            ("newer-songs", &newer_songs, &[]),
        ]);

        let mut stopped: Vec<_> = offers.obstacles.keys().map(String::as_str).collect();
        stopped.sort_unstable();
        assert_eq!(stopped, ["first", "newer-songs"]);
    }

    /// The one that joins their descriptions can be the one that is still being loaded.
    #[test]
    fn plugins_that_clash_are_undecided_until_all_are_loaded() {
        let [a, b] = ["a: bool", "b: u8"].map(|fields| [description("songs", fields)]);

        let offers = settle_when(&[("a", &a, &[]), ("b", &b, &[])], false);

        assert_eq!(
            offers.obstacles,
            ["a", "b"]
                .map(|module_id| (module_id.to_owned(), Obstacle::Undecided))
                .into()
        );
    }

    /// Each has 14 of 16 large interfaces, and needs the other two and one that nobody has.
    #[test]
    fn large_descriptions_are_settled_in_time() {
        const PLUGINS: usize = 20;
        const INTERFACES: usize = 16;
        let fields: String = (0..600)
            .map(|index| format!("field{index}: bool, "))
            .collect();
        let names: Vec<_> = (0..INTERFACES)
            .map(|index| format!("part{index}"))
            .collect();
        let is_missing = |plugin: usize, index: usize| (index + plugin) % INTERFACES < 2;
        let contracts: Vec<(String, Vec<_>, Vec<_>)> = (0..PLUGINS)
            .map(|plugin| {
                let (lacks, has): (Vec<_>, Vec<_>) =
                    (0..INTERFACES).partition(|index| is_missing(plugin, *index));
                let mut requires: Vec<_> = lacks
                    .iter()
                    .map(|index| interface(&format!("com.alice:{}@1", names[*index])))
                    .collect();
                requires.push(interface("com.alice:nowhere@1"));
                let brings = has.iter().map(|index| description(&names[*index], &fields));
                (format!("p{plugin}"), brings.collect(), requires)
            })
            .collect();
        let plugins: Vec<TestPlugin<'_>> = contracts
            .iter()
            .map(|(module_id, brings, requires)| (&**module_id, &**brings, &**requires))
            .collect();

        for is_complete in [true, false] {
            let started = Instant::now();
            let offers = settle_when(&plugins, is_complete);

            assert!(
                started.elapsed() < Duration::from_secs(2),
                "{:?}",
                started.elapsed()
            );
            assert_eq!(offers.obstacles.len(), PLUGINS);
        }
    }

    /// Six plugins have each interface of a chain, which is 60 million ways to a dead end.
    #[test]
    fn plugins_that_need_a_lot_of_each_other_are_settled_in_time() {
        const STEPS: usize = 10;
        let interfaces: Vec<_> = (0..=STEPS)
            .map(|step| interface(&format!("com.alice:step{step}@1")))
            .collect();
        let descriptions: Vec<_> = (0..STEPS)
            .map(|step| [description(&format!("step{step}"), "a: bool")])
            .collect();
        let module_ids: Vec<_> = (0..60).map(|index| format!("p{index}")).collect();
        let plugins: Vec<TestPlugin<'_>> = module_ids
            .iter()
            .enumerate()
            .map(|(index, module_id)| {
                let step = index % STEPS;
                (
                    module_id.as_str(),
                    &descriptions[step][..],
                    &interfaces[step + 1..step + 2],
                )
            })
            .collect();

        let started = Instant::now();
        let offers = settle(&plugins);

        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(offers.obstacles.len(), plugins.len());
    }

    /// Whether these can run together: of each interface one description has all that the others
    /// have, and each that is required is there.
    fn fit(plugins: &[&LoadedPlugin<'_>]) -> bool {
        let brought: Vec<_> = plugins.iter().flat_map(|plugin| plugin.brings).collect();
        let of = |interface| brought.iter().filter(move |it| it.interface() == interface);
        brought.iter().all(|it| {
            let grew_from_all = |largest: &&&Arc<Description>| {
                of(it.interface()).all(|other| largest.check_growth_from(other).is_ok())
            };
            of(it.interface()).any(|largest| grew_from_all(&largest))
        }) && plugins
            .iter()
            .flat_map(|plugin| plugin.requires)
            .all(|required| of(required).next().is_some())
    }

    /// Compares it with every group that there is. In half of the sets a plugin can bring all that two
    /// others bring apart, and so make room for one that clashes. Not all of those groups are found.
    #[test]
    fn all_plugins_that_can_run_do_so_and_none_of_them_is_stopped_after_the_last_load() {
        const PLUGINS: usize = 5;
        let module_ids = ["p0", "p1", "p2", "p3", "p4"];
        let known = ["songs", "queue", "extra"].map(|name| {
            ["a: bool", "a: bool, b: u8", "a: string", "b: u8"]
                .map(|fields| description(name, fields))
        });
        let mut random = 0x2545_f491_4f6c_dd1d_u64;
        let mut below = |limit: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            usize::try_from(random >> 33).unwrap() % limit
        };

        for set in 0..2_000 {
            let versions = 3 + set % 2;
            let contracts = [(); PLUGINS].map(|()| {
                let mut brings = Vec::new();
                let mut requires = Vec::new();
                for descriptions in &known {
                    match below(8) {
                        0..3 => brings.push(Arc::clone(&descriptions[below(versions)])),
                        3..5 => requires.push(descriptions[0].interface().clone()),
                        _ => {}
                    }
                }
                if below(8) == 0 {
                    requires.push(interface("com.alice:nowhere@1"));
                }
                (brings, requires)
            });
            let mut load_order: Vec<usize> = Vec::new();
            for index in 0..PLUGINS {
                load_order.insert(below(index + 1), index);
            }
            let loaded = |count: usize| -> Vec<LoadedPlugin<'_>> {
                let is_loaded = |index: &usize| load_order[..count].contains(index);
                (0..PLUGINS)
                    .filter(is_loaded)
                    .map(|index| {
                        let (brings, requires) = &contracts[index];
                        LoadedPlugin {
                            module_id: module_ids[index],
                            brings,
                            requires,
                            // One that brings nothing can be of another maker.
                            waits_for_its_maker: !brings.is_empty()
                                && (0..PLUGINS).any(|other| {
                                    !is_loaded(&other) && !contracts[other].0.is_empty()
                                }),
                        }
                    })
                    .collect()
            };
            let story = || format!("{contracts:#?} loaded in the order {load_order:?}");

            let plugins = loaded(PLUGINS);
            let offers = Offers::settle(&plugins, InterfaceId::is_of_the_app);
            let (stopped, running): (Vec<_>, Vec<_>) = plugins
                .iter()
                .partition(|plugin| offers.obstacles.contains_key(plugin.module_id));
            assert!(fit(&running), "{}", story());
            for group in 1..1_usize << stopped.len() {
                let mut more = running.clone();
                more.extend(
                    (0..stopped.len())
                        .filter(|index| group >> index & 1 == 1)
                        .map(|index| stopped[index]),
                );
                assert!(
                    versions > 3 || !fit(&more),
                    "{} can run in {}",
                    more.len(),
                    story()
                );
            }

            for (index, module_id) in module_ids.iter().enumerate() {
                let mut obstacles = offers.obstacles.clone();
                if obstacles.remove(*module_id).is_some() {
                    let mut others = loaded(PLUGINS);
                    others.remove(index);
                    let offers = Offers::settle(&others, InterfaceId::is_of_the_app);
                    assert_eq!(offers.obstacles, obstacles, "{module_id} in {}", story());
                }
            }

            for count in 1..PLUGINS {
                let plugins = loaded(count);
                let so_far =
                    Offers::settle_for_now(&plugins, InterfaceId::is_of_the_app, &HashMap::new());
                let running: Vec<_> = plugins
                    .iter()
                    .filter(|plugin| !so_far.obstacles.contains_key(plugin.module_id))
                    .collect();
                assert!(fit(&running), "after {count} loads: {}", story());
                for plugin in running {
                    assert!(!plugin.waits_for_its_maker, "{}", story());
                    assert!(
                        !offers.obstacles.contains_key(plugin.module_id),
                        "{} starts after {count} loads and stops again: {}",
                        plugin.module_id,
                        story()
                    );
                }
            }
        }
    }

    #[test]
    fn plugins_that_each_have_a_part_of_a_third_one_all_run() {
        let [a, b, both] =
            ["a: bool", "b: u8", "a: bool, b: u8"].map(|fields| [description("songs", fields)]);

        for order in [[&a, &b, &both], [&both, &a, &b], [&a, &both, &b]] {
            let [first, second, third] = order;
            let offers = settle(&[
                ("first", first, &[]),
                ("second", second, &[]),
                ("third", third, &[]),
            ]);

            assert_eq!(offers.obstacles, HashMap::new());
            assert!(Arc::ptr_eq(
                &offers.interfaces[&interface("com.alice:songs@1")],
                &both[0]
            ));
        }
    }

    /// The instances that stay were started with what there was.
    #[test]
    fn what_there_was_counts_until_all_are_loaded() {
        let [small, joined, grown, other] =
            ["a: bool", "a: bool, b: u8", "a: bool, c: u8", "a: string"]
                .map(|fields| description("songs", fields));
        let songs = interface("com.alice:songs@1");
        let before = HashMap::from([(songs.clone(), Arc::clone(&joined))]);
        let now = |brings: &[&Arc<Description>]| {
            let brings: Vec<_> = brings.iter().map(|it| [Arc::clone(it)]).collect();
            let plugins: Vec<_> = ["p0", "p1"]
                .into_iter()
                .zip(&brings)
                .map(|(module_id, brings)| LoadedPlugin {
                    module_id,
                    brings,
                    requires: &[],
                    waits_for_its_maker: false,
                })
                .collect();
            let mut offers = Offers::settle_for_now(&plugins, InterfaceId::is_of_the_app, &before);
            offers.interfaces.remove(&songs).unwrap()
        };

        assert!(Arc::ptr_eq(&now(&[]), &joined));
        assert!(Arc::ptr_eq(&now(&[&small]), &joined));
        assert!(Arc::ptr_eq(&now(&[&small, &other]), &joined));
        // The one with the joined description is gone, and this one runs in any case.
        assert!(Arc::ptr_eq(&now(&[&small, &grown]), &grown));
    }

    #[test]
    fn nothing_is_missing_while_a_plugin_is_being_loaded() {
        let needs = [interface("com.alice:songs@1")];

        let offers = settle_when(&[("wall", &[], &needs)], false);

        assert_eq!(
            offers.obstacles,
            HashMap::from([("wall".to_owned(), Obstacle::Undecided)])
        );
    }
}
