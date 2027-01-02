//! Commands from one module to another, which the UI and the logic of a module send the same way.
//!
//! The host looks up the interface and the command, whether the sender may use it and what the
//! target takes, and only then puts the command in the queue of the target. The target does
//! what is in there one at a time, in the order in which it came. Nobody holds a thread while it
//! waits: a sender gets a future, and a module that waits for another one lets the others go on.
//!
//! The app has instances of its own too, such as the decks. A command for one of those goes to the
//! [`AppCommands`] of the interface, in JSON both ways.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::{Map, Value};
use specta::Type;
use streamline_plugin_api::{InterfaceId, InterfaceSchema};
use wasmtime::StoreContextMut;
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, Linker, Val};

use crate::Description;
use crate::logic::{InstanceKey, InstanceState, LoadError, Logic};
use crate::modules::{Contract, Modules, Running, Sender};
use crate::payload::{self, PayloadError, Signature, TypeReader, camel_case};
use crate::runtime::CallError;

/// Why a command has no result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type, thiserror::Error)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommandError {
    #[error("there is no such interface")]
    UnknownInterface,
    /// The interface is there, but not with this major version.
    #[error("there is no such version of the interface")]
    UnknownVersion,
    #[error("the interface has no such command")]
    UnknownCommand,
    #[error("the payload doesn't fit the command: {problem}")]
    WrongPayload { problem: String },
    /// The payload or the result takes more than `MAX_PAYLOAD_BYTES`.
    #[error("the payload or the result is too large")]
    TooLarge,
    /// The manifest of the sender doesn't require control over the interface. For a command that
    /// only reads, it doesn't require the interface at all.
    #[error("the module may not send this command")]
    Denied,
    /// The target or the sender is not running.
    #[error("the module is not running")]
    Unavailable,
    /// The target doesn't have the interface, or an older version of it without this command.
    #[error("the module doesn't have this command")]
    Unsupported,
    /// Too many calls wait for the target. Later there may be room.
    #[error("the module has too many calls waiting")]
    Busy,
    /// The target waits for the sender, itself or through others.
    #[error("the module waits for the one that sends the command")]
    Circular,
    /// The target refused.
    #[error("{reason}")]
    Failed { reason: String },
}

impl CommandError {
    /// The error as the result of a command, with the `call-error` that a module gets.
    fn to_result(&self) -> Val {
        let (name, reason) = match self {
            CommandError::Unavailable => ("unavailable", None),
            CommandError::Busy => ("busy", None),
            CommandError::Circular => ("circular", None),
            CommandError::Denied => ("denied", None),
            // A module can only send what is in its WIT, so it is newer than the app or the target.
            CommandError::UnknownInterface
            | CommandError::UnknownVersion
            | CommandError::UnknownCommand
            | CommandError::WrongPayload { .. }
            | CommandError::Unsupported => ("unsupported", None),
            CommandError::TooLarge => ("too-large", None),
            CommandError::Failed { reason } => ("failed", Some(reason)),
        };
        let reason = reason.map(|reason| Box::new(Val::String(reason.clone())));
        Val::Result(Err(Some(Box::new(Val::Variant(name.to_owned(), reason)))))
    }

    /// The error that a target gave as a `call-error`.
    fn from_call_error(error: Option<&Val>) -> Self {
        let Some(Val::Variant(name, reason)) = error else {
            return CommandError::Unsupported;
        };
        match (name.as_str(), reason.as_deref()) {
            ("unavailable", _) => CommandError::Unavailable,
            ("busy", _) => CommandError::Busy,
            ("circular", _) => CommandError::Circular,
            ("denied", _) => CommandError::Denied,
            ("too-large", _) => CommandError::TooLarge,
            ("failed", Some(Val::String(reason))) => CommandError::Failed {
                reason: reason.clone(),
            },
            _ => CommandError::Unsupported,
        }
    }
}

impl From<PayloadError> for CommandError {
    fn from(error: PayloadError) -> Self {
        match error {
            PayloadError::TooLarge => CommandError::TooLarge,
            PayloadError::Wrong(problem) => CommandError::WrongPayload {
                problem: problem.to_string(),
            },
        }
    }
}

impl From<CallError> for CommandError {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Busy => CommandError::Busy,
            CallError::Unavailable | CallError::Crashed(_) => CommandError::Unavailable,
            // The arguments fit what the sender knows, so the target has another idea of it.
            CallError::Unsupported | CallError::WrongArguments => CommandError::Unsupported,
        }
    }
}

/// A command that a module has.
pub(crate) struct Command {
    /// The names that wasmtime knows it by.
    pub(crate) export: String,
    pub(crate) function: String,
    pub(crate) signature: Signature,
}

impl Command {
    /// What the one that sent the command gets, in JSON.
    pub(crate) fn result(&self, answer: Option<Val>) -> Result<Value, CommandError> {
        match checked(answer, &self.signature)? {
            Val::Result(Ok(result)) => {
                Ok(result.map_or(Value::Null, |result| payload::to_json(&result)))
            }
            Val::Result(Err(error)) => Err(CommandError::from_call_error(error.as_deref())),
            _ => Err(CommandError::Unsupported),
        }
    }
}

/// Those of a module, by the names of the interface and the command.
pub(crate) type Commands = HashMap<(String, String), Arc<Command>>;

/// A command for an instance that the app has itself, so one that isn't a module that runs. Nothing
/// is known here of which there are.
pub struct AppCommand<'a> {
    pub sender: Sender,
    pub instance: &'a str,
    pub name: &'a str,
    /// An object with the arguments by their names.
    pub arguments: Value,
}

/// Does the commands of an interface for the instances that the app has itself. For one that isn't
/// there it answers [`CommandError::Unavailable`].
///
/// It must not wait. The command has started or has its place in a queue when this returns, also
/// when nobody waits for the answer, so the app can do the commands in the order in which they were
/// sent.
pub type AppCommands = dyn Fn(AppCommand<'_>) -> AppAnswer + Send + Sync;

pub type AppAnswer = Pin<Box<dyn Future<Output = Result<Value, CommandError>> + Send>>;

/// Logic that sends a command: an instance, or background work of it, which waits apart.
struct LogicSender {
    instance: InstanceKey,
    waits_as: u64,
}

/// Who gets a command once it may be sent.
enum Target {
    Module(ModuleTarget),
    App(Arc<AppCommands>),
}

struct ModuleTarget {
    number: u64,
    command: Arc<Command>,
}

impl Modules {
    /// Sends a command to an instance, for the UI of an instance. The payload is an object with
    /// the arguments by their names, and the result is JSON too.
    ///
    /// The command is in the queue of the target when this returns, so commands run in the order
    /// in which they were sent. A command also runs when nobody waits for the result.
    pub fn send(
        &self,
        sender_id: &str,
        target_id: &str,
        interface: &str,
        command: &str,
        payload: &Value,
    ) -> impl Future<Output = Result<Value, CommandError>> + Send + use<> {
        let sent = self.sender(sender_id).and_then(|sender| {
            match self.target(sender_id, &sender.contract, target_id, interface, command)? {
                Target::Module(target) => {
                    let arguments = target.command.signature.read(payload)?;
                    let answer = self.call(target_id, &target, arguments)?;
                    Ok(Sent::Module(answer, target.command))
                }
                Target::App(commands) => {
                    payload::check_size(payload)?;
                    let arguments = match payload {
                        Value::Null => Value::Object(Map::new()),
                        given => given.clone(),
                    };
                    Ok(Sent::App(commands(AppCommand {
                        sender,
                        instance: target_id,
                        name: command,
                        arguments,
                    })))
                }
            }
        });
        async move {
            match sent? {
                Sent::Module(answer, command) => command.result(answer.await?),
                Sent::App(answer) => answer.await,
            }
        }
    }

    /// Sends a command for the logic of an instance, which waits for the result.
    async fn send_from_logic(
        &self,
        LogicSender { instance, waits_as }: LogicSender,
        contract: &Contract,
        interface: &str,
        command: &str,
        signature: &Signature,
        all_arguments: &[Val],
    ) -> Result<Val, CommandError> {
        let Some((Val::String(target_id), arguments)) = all_arguments.split_first() else {
            return Err(CommandError::Unsupported);
        };
        let target = match self.target(&instance.id, contract, target_id, interface, command)? {
            Target::Module(target) => target,
            Target::App(commands) => {
                between_modules(signature.check_arguments(all_arguments))?;
                let sender = self
                    .running()
                    .get(&instance.id)
                    .filter(|running| running.instance.key == instance)
                    .map(Running::sender)
                    .ok_or(CommandError::Unavailable)?;
                let command = AppCommand {
                    sender,
                    instance: target_id,
                    name: command,
                    arguments: signature.arguments_for_the_app(all_arguments),
                };
                let answer = commands(command).await?;
                return between_modules(signature.read_result_of_the_app(&answer));
            }
        };
        // The sender knows the command by its own types. In those of the target the same value can
        // take much more memory.
        between_modules(target.command.signature.check_arguments(arguments))?;
        // Until the answer is there, or the sender is gone.
        let _waiting = self.waits.begin(waits_as, target.number)?;
        let answer = self.call(target_id, &target, arguments.to_vec())?.await?;
        checked(answer, signature)
    }

    /// Finds the command that a sender means, and refuses it when it may not send it. An instance
    /// may send itself everything.
    fn target(
        &self,
        sender_id: &str,
        sender: &Contract,
        target_id: &str,
        interface: &str,
        command: &str,
    ) -> Result<Target, CommandError> {
        let known = self.interface(interface).map_err(|error| {
            // One that comes with a plugin, and there is none now.
            if sender.reads(interface) {
                CommandError::Unavailable
            } else {
                error
            }
        })?;
        if !known.has_command(command) {
            return Err(CommandError::UnknownCommand);
        }
        if sender_id != target_id && !sender.may_send(interface, &known, command) {
            return Err(CommandError::Denied);
        }
        let running = self.running();
        let Some(target) = running.get(target_id) else {
            drop(running);
            let commands = self.app_commands(interface);
            return commands.map(Target::App).ok_or(CommandError::Unavailable);
        };
        let name = (interface.to_owned(), command.to_owned());
        let command = target
            .commands
            .get(&name)
            .ok_or(CommandError::Unsupported)?;
        Ok(Target::Module(ModuleTarget {
            number: target.instance.key.number,
            command: Arc::clone(command),
        }))
    }

    /// Puts a command in the queue of its target, which has to be the instance that was found.
    fn call(
        &self,
        target_id: &str,
        target: &ModuleTarget,
        arguments: Vec<Val>,
    ) -> Result<impl Future<Output = Result<Option<Val>, CallError>> + Send + use<>, CommandError>
    {
        let running = self.running();
        let instance = running
            .get(target_id)
            .map(|running| &running.instance)
            .filter(|instance| instance.key.number == target.number)
            .ok_or(CommandError::Unavailable)?;
        let Command {
            export, function, ..
        } = &*target.command;
        Ok(instance.call_checked(export, function, arguments))
    }
}

/// A command that is on its way, and whom to wait for.
enum Sent<Answer> {
    Module(Answer, Arc<Command>),
    App(AppAnswer),
}

/// The result of a command, when it is what the one that gets it expects and not too large. A
/// module that gets anything else is stopped by it.
fn checked(answer: Option<Val>, signature: &Signature) -> Result<Val, CommandError> {
    let answer = answer.ok_or(CommandError::Unsupported)?;
    between_modules(signature.check_result(&answer))?;
    Ok(answer)
}

/// A value that a module gave has the type that the module knows. When it doesn't fit, the other
/// one knows the command with another type.
fn between_modules<T>(check: Result<T, PayloadError>) -> Result<T, CommandError> {
    check.map_err(|err| match err {
        PayloadError::TooLarge => CommandError::TooLarge,
        PayloadError::Wrong(_) => CommandError::Unsupported,
    })
}

/// Finds the commands of an interface that a module implements. It has to export the interface,
/// but may have an older version of it without some of the commands.
pub(crate) fn implemented(
    logic: &Logic,
    interface: &InterfaceId,
    schema: &InterfaceSchema,
    types: &mut TypeReader,
) -> Result<Commands, LoadError> {
    let mut commands = Commands::new();
    if schema.commands().next().is_none() {
        return Ok(commands);
    }
    let component = logic.component.component();
    let export = interface.commands_export();
    let Some((ComponentItem::ComponentInstance(functions), _)) =
        component.get_export(None, export.as_str())
    else {
        return Err(LoadError::NotImplemented(format!(
            "{interface}: it doesn't export {export}"
        )));
    };
    for (function, item) in functions.exports(component.engine()) {
        let ComponentItem::ComponentFunc(function_type) = item.ty else {
            continue;
        };
        let command = camel_case(function);
        // The app may be older than the module, and then nobody can send this one.
        if !schema.has_command(&command) {
            continue;
        }
        let refused = |problem: &str| {
            LoadError::NotImplemented(format!("{function} of {interface}: {problem}"))
        };
        let signature = types
            .signature(&function_type)
            .map_err(|problem| refused(&problem))?;
        if !gives_call_error(&signature) {
            return Err(refused("its result has no call-error"));
        }
        let name = (interface.to_string(), command);
        let command = Command {
            export: export.clone(),
            function: function.to_owned(),
            signature,
        };
        commands.insert(name, Arc::new(command));
    }
    Ok(commands)
}

/// Finds the commands of an interface that the package of a module brings. It has to have all of
/// them, just like it describes them.
pub(crate) fn described(
    logic: &Logic,
    description: &Description,
    types: &mut TypeReader,
) -> Result<Commands, LoadError> {
    let interface = description.interface();
    let commands = implemented(logic, interface, &description.schema(), types)?;
    for command in description.commands().iter() {
        let name = (interface.to_string(), command.json_name.clone());
        let problem = match commands.get(&name) {
            Some(found) if found.signature == command.inside => continue,
            Some(_) => "it has other types than the description",
            None => "it doesn't export it",
        };
        return Err(LoadError::NotImplemented(format!(
            "{} of {interface}: {problem}",
            command.name
        )));
    }
    Ok(commands)
}

/// Gives a module the `client` of each interface of which it may send a command. It gets all the
/// functions that it imports: those that it may not send answer `denied`, and those that the app or
/// the target doesn't know answer `unsupported`.
pub(crate) fn link(
    linker: &mut Linker<InstanceState>,
    component: &Component,
    modules: &Arc<Modules>,
    contract: &Arc<Contract>,
) -> wasmtime::Result<()> {
    let engine = component.engine();
    let mut types = TypeReader::new();
    for (import, item) in component.component_type().imports(engine) {
        let (Some(interface), ComponentItem::ComponentInstance(functions)) =
            (InterfaceId::of_client_import(import), item.ty)
        else {
            continue;
        };
        let Some(interface) = contract.client_in_wit(&interface) else {
            return Err(wasmtime::Error::msg(format!(
                "it imports {import}, and its manifest doesn't require control over {interface}"
            )));
        };
        let mut client = linker.instance(import)?;
        for (function, item) in functions.exports(engine) {
            let ComponentItem::ComponentFunc(function_type) = item.ty else {
                continue;
            };
            let refused =
                |problem: &str| wasmtime::Error::msg(format!("{function} of {import}: {problem}"));
            let signature = types
                .signature(&function_type)
                .map_err(|problem| refused(&problem))?;
            if !signature.has_target() || !gives_call_error(&signature) {
                return Err(refused(
                    "it needs an instance as its first parameter and a call-error in its result",
                ));
            }
            let signature = Arc::new(signature);
            let (modules, contract) = (Arc::clone(modules), Arc::clone(contract));
            let (interface, command) = (interface.to_owned(), camel_case(function));
            client.func_new_async(
                function,
                move |caller: StoreContextMut<'_, InstanceState>, _, arguments, results| {
                    let (modules, contract) = (Arc::clone(&modules), Arc::clone(&contract));
                    let signature = Arc::clone(&signature);
                    let (interface, command) = (interface.clone(), command.clone());
                    Box::new(async move {
                        let sender = LogicSender {
                            instance: caller.data().key.clone(),
                            waits_as: caller.data().waits_as,
                        };
                        let answer = modules
                            .send_from_logic(
                                sender, &contract, &interface, &command, &signature, arguments,
                            )
                            .await;
                        results[0] = answer.unwrap_or_else(|error| error.to_result());
                        Ok(())
                    })
                },
            )?;
        }
    }
    Ok(())
}

/// Whether the function can answer with every error that the host has.
pub(crate) fn gives_call_error(signature: &Signature) -> bool {
    let reason = String::new();
    [
        CommandError::Unavailable,
        CommandError::Busy,
        CommandError::Circular,
        CommandError::Denied,
        CommandError::Unsupported,
        CommandError::TooLarge,
        CommandError::Failed { reason },
    ]
    .iter()
    .all(|error| signature.check_result(&error.to_result()).is_ok())
}

/// Which instance waits for which. An instance does one thing at a time, so it waits for one
/// other at most.
#[derive(Default)]
pub(crate) struct Waits(Mutex<HashMap<u64, u64>>);

/// Ends the wait of an instance when it is dropped.
struct Waiting<'a> {
    waits: &'a Waits,
    sender: u64,
}

impl Waits {
    /// Refuses a wait that would never end, because the target waits for the sender already.
    fn begin(&self, sender: u64, target: u64) -> Result<Waiting<'_>, CommandError> {
        let mut waits = self.lock();
        let mut next = Some(target);
        while let Some(instance) = next {
            if instance == sender {
                return Err(CommandError::Circular);
            }
            next = waits.get(&instance).copied();
        }
        waits.insert(sender, target);
        Ok(Waiting {
            waits: self,
            sender,
        })
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u64, u64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.waits.lock().remove(&self.sender);
    }
}
