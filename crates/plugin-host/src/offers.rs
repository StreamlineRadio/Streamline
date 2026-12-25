//! Which of the plugins that are loaded can run together, by the interfaces that they bring and
//! require.
//!
//! Two plugins of one maker can bring the same interface, and they don't have to have the same
//! version of it. As long as one only [grew](Description::check_growth_from) from the other they
//! run together, and the larger one counts. Otherwise the plugin that was installed first runs.

use std::collections::HashMap;
use std::sync::Arc;

use streamline_plugin_api::InterfaceId;

use crate::Description;

/// Why a plugin can't run while the others are as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Obstacle {
    /// A plugin that was installed before it has another idea of an interface.
    Clash {
        interface: InterfaceId,
        other_module: String,
        /// What is different.
        problem: String,
    },
    /// No plugin that is on brings an interface that it requires.
    Missing { interface: InterfaceId },
    /// One that is still being loaded may bring it.
    Undecided,
}

/// What a plugin brings and needs.
pub(crate) struct LoadedPlugin<'a> {
    pub module_id: &'a str,
    pub brings: &'a [Arc<Description>],
    pub requires: &'a [InterfaceId],
}

#[derive(Default)]
pub(crate) struct Offers {
    /// The largest description of every interface that a plugin which can run brings.
    pub interfaces: HashMap<InterfaceId, Arc<Description>>,
    /// By module id.
    pub obstacles: HashMap<String, Obstacle>,
}

impl Offers {
    /// `plugins` are in the order in which they were installed. `is_of_the_app` says which
    /// interfaces the app has, and `is_complete` that no plugin is being loaded.
    pub(crate) fn settle(
        plugins: &[LoadedPlugin<'_>],
        is_of_the_app: impl Fn(&InterfaceId) -> bool,
        is_complete: bool,
    ) -> Self {
        let mut brought: HashMap<InterfaceId, (&str, &Arc<Description>)> = HashMap::new();
        let mut obstacles = HashMap::new();
        for plugin in plugins {
            if let Some(clash) = plugin.brings.iter().find_map(|new| {
                let (other_module, known) = brought.get(new.interface())?;
                clash(new, known, other_module)
            }) {
                obstacles.insert(plugin.module_id.to_owned(), clash);
                continue;
            }
            for new in plugin.brings {
                let is_larger = brought
                    .get(new.interface())
                    .is_none_or(|(_, known)| known.check_growth_from(new).is_err());
                if is_larger {
                    brought.insert(new.interface().clone(), (plugin.module_id, new));
                }
            }
        }
        for plugin in plugins {
            let is_there = |interface: &InterfaceId| {
                is_of_the_app(interface) || brought.contains_key(interface)
            };
            let missing = plugin.requires.iter().find(|it| !is_there(it));
            if let Some(interface) = missing {
                let obstacle = if is_complete {
                    Obstacle::Missing {
                        interface: interface.clone(),
                    }
                } else {
                    Obstacle::Undecided
                };
                obstacles
                    .entry(plugin.module_id.to_owned())
                    .or_insert(obstacle);
            }
        }
        Offers {
            interfaces: brought
                .into_iter()
                .map(|(interface, (_, description))| (interface, Arc::clone(description)))
                .collect(),
            obstacles,
        }
    }
}

fn clash(new: &Description, known: &Description, other_module: &str) -> Option<Obstacle> {
    let problem = new.check_growth_from(known).err()?;
    known.check_growth_from(new).err()?;
    Some(Obstacle::Clash {
        interface: new.interface().clone(),
        other_module: other_module.to_owned(),
        problem,
    })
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

    fn settle(plugins: &[(&str, &[Arc<Description>], &[InterfaceId])]) -> Offers {
        settle_when(plugins, true)
    }

    fn settle_when(
        plugins: &[(&str, &[Arc<Description>], &[InterfaceId])],
        is_complete: bool,
    ) -> Offers {
        let plugins: Vec<_> = plugins
            .iter()
            .map(|(module_id, brings, requires)| LoadedPlugin {
                module_id,
                brings,
                requires,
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
    fn nothing_is_missing_while_a_plugin_is_being_loaded() {
        let needs = [interface("com.alice:songs@1")];

        let offers = settle_when(&[("wall", &[], &needs)], false);

        assert_eq!(
            offers.obstacles,
            HashMap::from([("wall".to_owned(), Obstacle::Undecided)])
        );
    }
}
