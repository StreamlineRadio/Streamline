//! The actions that the user can give a key. A module never hears of the key: it gets the commands that
//! its manifest has for the action, one when the key goes down and maybe one when it goes up.
//!
//! An instance that got the press of a key that is held gets the release too, once and after the press.
//! It has a place in the queue from the press on, so it also comes when the queue is full by then. An
//! instance that has to stop gets it first. Only a crash, the removal of the plugin and the end of the
//! app take it away. The next instance never hears of the key.

use std::collections::HashMap;
use std::mem;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Map, Value};
use specta::Type;
use streamline_plugin_api::Action;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::timeout;
use wasmtime::component::Val;

use crate::commands::{AppAnswer, AppCommand, Command, CommandError, Commands};
use crate::logic::LoadError;
use crate::modules::{Modules, Running, Sender, lock};
use crate::names::Name;
use crate::payload::Signature;
use crate::runtime::{Crash, Ended, Place, Queued};

/// How long an instance that has to stop gets for the releases that it didn't do yet.
pub(crate) const LAST_RELEASE: Duration = Duration::from_secs(1);

/// An action as the user sees it in the list of keys.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListedAction {
    pub id: String,
    /// By language.
    pub label: Name,
    /// Whether it goes on for as long as the user holds the key.
    pub hold: bool,
}

impl ListedAction {
    pub(crate) fn new(action: &Action) -> Self {
        ListedAction {
            id: action.id.clone(),
            label: action.label.by_language().clone(),
            hold: action.release_command.is_some(),
        }
    }
}

/// What a plugin that is loaded gets for its actions, by their ids.
pub(crate) type KeyCommands = HashMap<String, KeyCommand>;

pub(crate) struct KeyCommand {
    press: ReadyCommand,
    release: Option<ReadyCommand>,
}

#[derive(Clone)]
struct ReadyCommand {
    command: Arc<Command>,
    arguments: Vec<Val>,
}

/// The release that an instance gets when the key goes up, with its place in the queue.
pub(crate) struct Held {
    place: Place,
    release: ReadyCommand,
}

impl Held {
    fn release(self) -> Queued {
        self.release.call(self.place)
    }
}

/// The keys that are down for the instances that the app has itself.
pub(crate) struct KeysOfTheApp {
    /// What the app gets when the key goes up, by the ids of the instance and the action. Locked while
    /// the app gets a command, so the release comes after the press.
    held: Mutex<HashMap<(String, String), HeldInTheApp>>,
    /// Who presses a key doesn't end like a module does.
    stopped: watch::Sender<()>,
    ended: watch::Sender<Option<Crash>>,
}

struct HeldInTheApp {
    sender: Sender,
    interface: String,
    release: String,
}

impl Default for KeysOfTheApp {
    fn default() -> Self {
        KeysOfTheApp {
            held: Mutex::default(),
            stopped: watch::Sender::new(()),
            ended: watch::Sender::new(None),
        }
    }
}

/// Finds the commands of each action, as the logic has them.
pub(crate) fn key_commands(
    actions: &[Action],
    commands: &Commands,
) -> Result<KeyCommands, LoadError> {
    let ready = |action: &Action, name: &str| {
        let command = commands.get(&(action.interface.to_string(), name.to_owned()));
        let signature = command.map(|command| &command.signature);
        let arguments = no_arguments(action, name, signature).map_err(LoadError::NotImplemented)?;
        let command = Arc::clone(command.expect("it has a signature"));
        Ok(ReadyCommand { command, arguments })
    };
    actions
        .iter()
        .map(|action| {
            let release = action.release_command.as_deref();
            let command = KeyCommand {
                press: ready(action, &action.command)?,
                release: release.map(|name| ready(action, name)).transpose()?,
            };
            Ok((action.id.clone(), command))
        })
        .collect()
}

/// What a command of an action gets from a key, which has nothing to give. The error says what is wrong
/// with a command that isn't there or that needs more.
pub(crate) fn no_arguments(
    action: &Action,
    command: &str,
    signature: Option<&Signature>,
) -> Result<Vec<Val>, String> {
    let Action { id, interface, .. } = action;
    let signature = signature
        .ok_or_else(|| format!("the action {id}: {interface} has no command `{command}`"))?;
    signature.read(&Value::Null).map_err(|_| {
        format!("the action {id}: `{command}` of {interface} needs arguments, and a key gives none")
    })
}

impl ReadyCommand {
    fn call(self, place: Place) -> Queued {
        let Command {
            export, function, ..
        } = &*self.command;
        place.call(export, function, self.arguments, true)
    }
}

impl Modules {
    /// Gives a plugin that runs the command of an action. See
    /// [`ModuleLifecycle::press`](crate::ModuleLifecycle::press).
    pub(crate) fn press(
        &self,
        instance_id: &str,
        action_id: &str,
    ) -> impl Future<Output = Result<(), CommandError>> + Send + use<> {
        let pressed = self.try_to_press(instance_id, action_id);
        async move {
            let Some((queued, command)) = pressed? else {
                return Ok(());
            };
            command.result(queued.answer().await?).map(drop)
        }
    }

    /// `None` when the key was down already.
    fn try_to_press(
        &self,
        instance_id: &str,
        action_id: &str,
    ) -> Result<Option<(Queued, Arc<Command>)>, CommandError> {
        // Until both commands have their place, so a release can't come in between.
        let mut running = self.running();
        let target = running
            .get_mut(instance_id)
            .filter(|target| !target.has_to_stop)
            .ok_or(CommandError::Unavailable)?;
        let KeyCommand { press, release } = target
            .key_commands
            .get(action_id)
            .ok_or(CommandError::Unsupported)?;
        if target.held.contains_key(action_id) {
            return Ok(None);
        }
        let place = target.instance.place()?;
        if let Some(release) = release {
            let held = Held {
                place: target.instance.place()?,
                release: release.clone(),
            };
            target.held.insert(action_id.to_owned(), held);
        }
        let command = Arc::clone(&press.command);
        Ok(Some((press.clone().call(place), command)))
    }

    /// Stops an instance after the releases that it didn't do yet, those of the keys that are still down
    /// too. It gets [`LAST_RELEASE`] for all of them together. Without any it stops at once.
    pub(crate) fn stop_after_releases(self: &Arc<Self>, tasks: &Handle, instance_id: &str) {
        let mut running = self.running();
        let Some(target) = running.get_mut(instance_id) else {
            return;
        };
        if target.has_to_stop {
            return;
        }
        for (_, held) in mem::take(&mut target.held) {
            target.last_release = Some(held.release());
        }
        let Some(last_release) = target.last_release.take().filter(Queued::is_ahead) else {
            self.remove(&mut running, instance_id);
            return;
        };
        target.has_to_stop = true;
        let key = target.instance.key.clone();
        drop(running);
        let modules = Arc::clone(self);
        tasks.spawn(async move {
            let _ = timeout(LAST_RELEASE, last_release.answer()).await;
            let mut running = modules.running();
            let is_same = |target: &Running| target.instance.key == key;
            if running.get(&key.id).is_some_and(is_same) {
                modules.remove(&mut running, &key.id);
            }
        });
    }

    /// Waits until an instance that does its last releases is gone, [`LAST_RELEASE`] at most.
    pub(crate) async fn until_stopped(&self, instance_id: &str) {
        let stopping = self
            .running()
            .get(instance_id)
            .filter(|instance| instance.has_to_stop)
            .map(Running::sender);
        if let Some(stopping) = stopping {
            stopping.ended().await;
        }
    }

    /// The same as `press`, for an instance that the app has itself. `module_id` is the built-in module
    /// of the action.
    pub(crate) fn press_in_the_app(
        &self,
        module_id: &str,
        instance_id: &str,
        action: &Action,
    ) -> Result<Option<AppAnswer>, CommandError> {
        let keys = &self.keys_of_the_app;
        let interface = action.interface.to_string();
        let commands = self
            .app_commands(&interface)
            .ok_or(CommandError::Unavailable)?;
        let key = (instance_id.to_owned(), action.id.clone());
        let mut held = lock(&keys.held);
        if held.contains_key(&key) {
            return Ok(None);
        }
        let ended = Ended(keys.ended.subscribe());
        let sender = Sender::of_the_user(module_id, keys.stopped.subscribe(), ended);
        if let Some(release) = &action.release_command {
            let release = HeldInTheApp {
                sender: sender.clone(),
                interface,
                release: release.clone(),
            };
            held.insert(key, release);
        }
        Ok(Some(commands(AppCommand {
            sender,
            instance: instance_id,
            name: &action.command,
            arguments: Value::Object(Map::new()),
        })))
    }

    /// Gives an instance the release of an action when it has its key down. Nobody waits for what it
    /// answers: there is nothing to do about a key that is up.
    pub(crate) fn release(&self, instance_id: &str, action_id: &str) {
        let mut running = self.running();
        if let Some(target) = running.get_mut(instance_id)
            && let Some(held) = target.held.remove(action_id)
        {
            target.last_release = Some(held.release());
        }
        drop(running);

        let mut held = lock(&self.keys_of_the_app.held);
        let released = held.remove(&(instance_id.to_owned(), action_id.to_owned()));
        let Some(HeldInTheApp {
            sender,
            interface,
            release,
        }) = released
        else {
            return;
        };
        if let Some(commands) = self.app_commands(&interface) {
            drop(commands(AppCommand {
                sender,
                instance: instance_id,
                name: &release,
                arguments: Value::Object(Map::new()),
            }));
        }
    }
}
