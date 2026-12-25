//! Which of the plugins that are loaded can run together, by the interfaces that they bring and
//! require.
//!
//! Two plugins of one maker can bring the same interface, and they don't have to have the same
//! version of it. As long as one only [grew](Description::check_growth_from) from the other they
//! run together, and the larger one counts. Otherwise the plugin that was installed first runs.
//! A plugin that can't run itself is in nobody's way, and nobody can use what it brings.

use std::collections::{HashMap, HashSet};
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
    /// No plugin that can run brings an interface that it requires.
    Missing { interface: InterfaceId },
    /// It depends on a plugin that is still being loaded.
    Undecided,
}

/// What a plugin brings and needs.
pub(crate) struct LoadedPlugin<'a> {
    pub module_id: &'a str,
    pub brings: &'a [Arc<Description>],
    pub requires: &'a [InterfaceId],
    /// Whether a plugin that was installed before it is still being loaded, and may clash with it.
    pub waits_for_earlier: bool,
}

#[derive(Default)]
pub(crate) struct Offers {
    /// The largest description of every interface that a plugin which can run brings.
    pub interfaces: HashMap<InterfaceId, Arc<Description>>,
    /// By module id.
    pub obstacles: HashMap<String, Obstacle>,
}

/// The plugins that fit together, with the largest description of every interface.
#[derive(Default)]
struct Together<'a> {
    module_ids: HashSet<&'a str>,
    interfaces: HashMap<&'a InterfaceId, (&'a str, &'a Arc<Description>)>,
}

impl Offers {
    /// `plugins` are in the order in which they were installed. `is_of_the_app` says which
    /// interfaces don't come from plugins, and `is_complete` that no plugin is being loaded.
    pub(crate) fn settle(
        plugins: &[LoadedPlugin<'_>],
        is_of_the_app: impl Fn(&InterfaceId) -> bool,
        is_complete: bool,
    ) -> Self {
        let missing = |plugin: &LoadedPlugin<'_>, offered: &HashSet<&InterfaceId>| {
            let is_missing = |it: &&InterfaceId| {
                !is_of_the_app(it) && !offered.contains(it) && !plugin.brings(it)
            };
            plugin.requires.iter().find(is_missing).cloned()
        };
        // Those that miss something. While a plugin is being loaded that may still come, and an
        // instance of them can be running, so until then they keep their place.
        let mut waiting: HashSet<&str> = plugins
            .iter()
            .filter(|plugin| plugin.waits_for_earlier)
            .map(|plugin| plugin.module_id)
            .collect();
        let mut together = loop {
            let mut together = Together::default();
            for plugin in plugins {
                let has_place = !is_complete || !waiting.contains(plugin.module_id);
                if has_place && together.clash(plugin).is_none() {
                    together.add(plugin);
                }
            }
            let offered = together.offered(plugins, &waiting);
            let stuck: Vec<&str> = plugins
                .iter()
                .filter(|plugin| together.runs(plugin, &waiting))
                .filter(|plugin| missing(plugin, &offered).is_some())
                .map(|plugin| plugin.module_id)
                .collect();
            if stuck.is_empty() {
                break together;
            }
            waiting.extend(stuck);
        };
        // What the last round let in can be what others were waiting for.
        while let Some(plugin) = plugins.iter().find(|plugin| {
            !together.module_ids.contains(plugin.module_id)
                && together.clash(plugin).is_none()
                && missing(plugin, &together.offered(plugins, &waiting)).is_none()
        }) {
            together.add(plugin);
            waiting.remove(plugin.module_id);
        }

        let offered = together.offered(plugins, &waiting);
        let obstacle = |plugin: &LoadedPlugin<'_>| {
            if together.runs(plugin, &waiting) {
                return None;
            }
            let is_undecided = !is_complete
                && match together.clash(plugin) {
                    Some((_, other_module, _)) => waiting.contains(other_module),
                    None => true,
                };
            if is_undecided {
                return Some(Obstacle::Undecided);
            }
            if is_complete && let Some(interface) = missing(plugin, &offered) {
                return Some(Obstacle::Missing { interface });
            }
            let (interface, other_module, problem) = together.clash(plugin)?;
            Some(Obstacle::Clash {
                interface: interface.clone(),
                other_module: other_module.to_owned(),
                problem,
            })
        };
        Offers {
            obstacles: plugins
                .iter()
                .filter_map(|plugin| Some((plugin.module_id.to_owned(), obstacle(plugin)?)))
                .collect(),
            interfaces: together
                .interfaces
                .into_iter()
                .map(|(interface, (_, description))| (interface.clone(), Arc::clone(description)))
                .collect(),
        }
    }
}

impl LoadedPlugin<'_> {
    fn brings(&self, interface: &InterfaceId) -> bool {
        self.brings.iter().any(|it| it.interface() == interface)
    }
}

impl<'a> Together<'a> {
    fn add(&mut self, plugin: &LoadedPlugin<'a>) {
        self.module_ids.insert(plugin.module_id);
        for new in plugin.brings {
            let is_larger = self
                .interfaces
                .get(new.interface())
                .is_none_or(|(_, known)| known.check_growth_from(new).is_err());
            if is_larger {
                self.interfaces
                    .insert(new.interface(), (plugin.module_id, new));
            }
        }
    }

    /// The first interface of which the plugin has another idea, the plugin that has the known one,
    /// and what is different.
    fn clash(&self, plugin: &LoadedPlugin<'a>) -> Option<(&'a InterfaceId, &'a str, String)> {
        plugin.brings.iter().find_map(|new| {
            let (other_module, known) = self.interfaces.get(new.interface())?;
            let problem = new.check_growth_from(known).err()?;
            known.check_growth_from(new).err()?;
            Some((new.interface(), *other_module, problem))
        })
    }

    /// Whether nothing keeps the plugin from running.
    fn runs(&self, plugin: &LoadedPlugin<'a>, waiting: &HashSet<&str>) -> bool {
        self.module_ids.contains(plugin.module_id) && !waiting.contains(plugin.module_id)
    }

    /// What the plugins that run bring.
    fn offered(
        &self,
        plugins: &[LoadedPlugin<'a>],
        waiting: &HashSet<&str>,
    ) -> HashSet<&'a InterfaceId> {
        plugins
            .iter()
            .filter(|plugin| self.runs(plugin, waiting))
            .flat_map(|plugin| plugin.brings)
            .map(|description| description.interface())
            .collect()
    }
}

#[cfg(test)]
mod tests {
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
                waits_for_earlier: false,
            })
            .collect();
        let is_of_the_app = |interface: &InterfaceId| interface.is_of_the_app();
        Offers::settle(&plugins, is_of_the_app, is_complete)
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

    /// The instance of a plugin that waits can be running, as while the one it needs is updated.
    #[test]
    fn a_plugin_that_waits_keeps_its_place_while_a_plugin_is_being_loaded() {
        let songs = [description("songs", "a: bool")];
        let other = [description("songs", "a: string")];
        let nowhere = [interface("com.alice:nowhere@1")];

        let offers = settle_when(
            &[("first", &songs, &nowhere), ("other", &other, &[])],
            false,
        );

        assert_eq!(
            offers.obstacles,
            HashMap::from([
                ("first".to_owned(), Obstacle::Undecided),
                ("other".to_owned(), Obstacle::Undecided),
            ])
        );
        assert!(Arc::ptr_eq(
            &offers.interfaces[&interface("com.alice:songs@1")],
            &songs[0]
        ));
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
