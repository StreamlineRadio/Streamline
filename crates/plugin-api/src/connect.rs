//! `connect` of a port in the manifest: where the app connects it as long as the user doesn't.

use std::fmt;
use std::str::FromStr;

use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{Error as _, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::manifest::is_port_name;
use crate::{HostNode, InterfaceId, ModuleId};

const MAX_TARGETS: usize = 50;
const FREE: &str = "?free";
const INTERFACE: &str = "interface:";
const NOTHING: &str = "none";

/// Where a port wants to be connected. In the manifest it is one target, a list of them, or
/// `{ firstOf = [..], else = [..] }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connect {
    /// All of these that can be reached.
    All(Vec<Target>),
    /// The first of `first_of` that can be reached, and else all of `otherwise` that can.
    FirstOf {
        first_of: Vec<Target>,
        otherwise: Vec<Target>,
    },
}

/// What a port can be connected to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Target {
    /// `host:master`, `host:monitor` or `bus:<name>`.
    Host(HostNode),
    /// `com.alice.mixer`, or one port of it as in `com.alice.mixer#voice`.
    Module {
        module_id: ModuleId,
        port: Option<String>,
        /// With `?free` at its end: only one that has no connection yet.
        is_free: bool,
    },
    /// `interface:com.alice:mixer@1#voice`: that port of any module that implements the interface.
    Interface {
        interface: InterfaceId,
        port: String,
        is_free: bool,
    },
    /// `none`: the port stays without a connection, also an output.
    Nothing,
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum InvalidTarget {
    #[error(
        "{0:?} is nothing to connect a port to, such as \"host:master\", \"host:monitor\", \
         \"bus:cue\", \"com.alice.mixer\", \"com.alice.mixer#voice\", \
         \"interface:com.alice:mixer@1#voice\" or \"none\""
    )]
    Unknown(String),
    #[error("{0:?} has \"?free\", which is only for a module or an interface")]
    NeverFree(String),
    #[error("{0:?} names no port, as \"interface:com.alice:mixer@1#voice\" does")]
    NoPort(String),
}

impl Target {
    pub fn is_free(&self) -> bool {
        match self {
            Target::Module { is_free, .. } | Target::Interface { is_free, .. } => *is_free,
            Target::Host(_) | Target::Nothing => false,
        }
    }

    /// The port that it names of a module.
    pub fn port(&self) -> Option<&str> {
        match self {
            Target::Module { port, .. } => port.as_deref(),
            Target::Interface { port, .. } => Some(port),
            Target::Host(_) | Target::Nothing => None,
        }
    }
}

impl FromStr for Target {
    type Err = InvalidTarget;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let unknown = || InvalidTarget::Unknown(text.to_owned());
        let (name, is_free) = match text.strip_suffix(FREE) {
            Some(name) => (name, true),
            None => (text, false),
        };
        let (node, port) = match name.split_once('#') {
            Some((node, port)) if is_port_name(port) => (node, Some(port.to_owned())),
            Some(_) => return Err(unknown()),
            None => (name, None),
        };
        if let Some(interface) = node.strip_prefix(INTERFACE) {
            let interface = interface.parse().map_err(|_| unknown())?;
            let port = port.ok_or_else(|| InvalidTarget::NoPort(text.to_owned()))?;
            return Ok(Target::Interface {
                interface,
                port,
                is_free,
            });
        }
        if let Ok(module_id) = node.parse() {
            return Ok(Target::Module {
                module_id,
                port,
                is_free,
            });
        }
        let target = match name {
            NOTHING => Target::Nothing,
            _ => Target::Host(name.parse().map_err(|_| unknown())?),
        };
        if is_free {
            return Err(InvalidTarget::NeverFree(text.to_owned()));
        }
        Ok(target)
    }
}

impl TryFrom<String> for Target {
    type Error = InvalidTarget;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<Target> for String {
    fn from(target: Target) -> Self {
        target.to_string()
    }
}

impl fmt::Display for Target {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::Host(node) => node.fmt(formatter)?,
            Target::Module {
                module_id, port, ..
            } => {
                module_id.fmt(formatter)?;
                if let Some(port) = port {
                    write!(formatter, "#{port}")?;
                }
            }
            Target::Interface {
                interface, port, ..
            } => write!(formatter, "{INTERFACE}{interface}#{port}")?,
            Target::Nothing => formatter.write_str(NOTHING)?,
        }
        formatter.write_str(if self.is_free() { FREE } else { "" })
    }
}

fn checked(field: &str, targets: Vec<Target>) -> Result<Vec<Target>, String> {
    if targets.is_empty() {
        return Err(format!(
            "`{field}` is an empty list: leave it out, or use {NOTHING:?} for a port without a \
             connection"
        ));
    }
    if targets.len() > MAX_TARGETS {
        return Err(format!(
            "`{field}` has {}, and {MAX_TARGETS} is the most",
            targets.len()
        ));
    }
    if targets.len() > 1 && targets.contains(&Target::Nothing) {
        return Err(format!(
            "`{field}` has {NOTHING:?} next to something to connect to"
        ));
    }
    let mut rest = targets.iter();
    while let Some(target) = rest.next() {
        if rest.as_slice().contains(target) {
            return Err(format!("`{field}` has {target} twice"));
        }
    }
    Ok(targets)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FirstOf {
    first_of: Vec<Target>,
    #[serde(rename = "else")]
    otherwise: Option<Vec<Target>>,
}

struct ConnectVisitor;

impl<'de> Visitor<'de> for ConnectVisitor {
    type Value = Connect;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "a target such as \"host:monitor\", a list of them, or `{ firstOf = [..], else = [..] }`",
        )
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Connect, E> {
        Ok(Connect::All(vec![text.parse().map_err(E::custom)?]))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, targets: A) -> Result<Connect, A::Error> {
        let targets = Vec::deserialize(SeqAccessDeserializer::new(targets))?;
        let targets = checked("connect", targets).map_err(A::Error::custom)?;
        Ok(Connect::All(targets))
    }

    fn visit_map<A: MapAccess<'de>>(self, fields: A) -> Result<Connect, A::Error> {
        let fields = FirstOf::deserialize(MapAccessDeserializer::new(fields))?;
        let first_of = checked("firstOf", fields.first_of).map_err(A::Error::custom)?;
        if first_of.contains(&Target::Nothing) {
            return Err(A::Error::custom(format!(
                "`firstOf` has {NOTHING:?}, which only `else` can have"
            )));
        }
        let otherwise = fields.otherwise.map(|targets| checked("else", targets));
        Ok(Connect::FirstOf {
            first_of,
            otherwise: otherwise
                .transpose()
                .map_err(A::Error::custom)?
                .unwrap_or_default(),
        })
    }
}

impl<'de> Deserialize<'de> for Connect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ConnectVisitor)
    }
}

impl Serialize for Connect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Connect::All(targets) => targets.serialize(serializer),
            Connect::FirstOf {
                first_of,
                otherwise,
            } => {
                let mut fields = serializer.serialize_map(None)?;
                fields.serialize_entry("firstOf", first_of)?;
                if !otherwise.is_empty() {
                    fields.serialize_entry("else", otherwise)?;
                }
                fields.end()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(connect: &str) -> Result<Connect, String> {
        #[derive(Deserialize)]
        struct Port {
            connect: Connect,
        }
        let port: Result<Port, _> = toml::from_str(&format!("connect = {connect}"));
        port.map(|port| port.connect).map_err(|err| err.to_string())
    }

    fn target(text: &str) -> Target {
        text.parse().unwrap()
    }

    fn all(targets: &[&str]) -> Connect {
        Connect::All(targets.iter().map(|text| target(text)).collect())
    }

    #[test]
    fn a_target_is_a_node_of_the_app_a_module_an_interface_or_nothing() {
        let module = |port: Option<&str>, is_free| Target::Module {
            module_id: "com.alice.mixer".parse().unwrap(),
            port: port.map(str::to_owned),
            is_free,
        };
        let interface = |port: &str, is_free| Target::Interface {
            interface: "com.alice:mixer@2".parse().unwrap(),
            port: port.to_owned(),
            is_free,
        };
        for (text, expected) in [
            ("host:master", Target::Host(HostNode::Master)),
            ("host:monitor", Target::Host(HostNode::Monitor)),
            (
                "bus:cue",
                Target::Host(HostNode::Bus("cue".parse().unwrap())),
            ),
            ("com.alice.mixer", module(None, false)),
            ("com.alice.mixer?free", module(None, true)),
            ("com.alice.mixer#voice", module(Some("voice"), false)),
            ("com.alice.mixer#in.a?free", module(Some("in.a"), true)),
            ("interface:com.alice:mixer@2#in", interface("in", false)),
            ("interface:com.alice:mixer@2#in?free", interface("in", true)),
            ("none", Target::Nothing),
        ] {
            assert_eq!(text.parse(), Ok(expected.clone()));
            assert_eq!(expected.to_string(), text);
        }
    }

    #[test]
    fn a_text_that_is_no_target_is_refused_with_what_is() {
        for text in [
            "",
            "?free",
            "#in",
            "mixer",
            "Com.Alice.Mixer",
            "com.alice.mixer ",
            "com.alice.mixer#",
            "com.alice.mixer#in put",
            "com.alice.mixer#in#out",
            "com.alice.mixer?free#in",
            "com.alice.mixer?free?free",
            "com.alice.mixer?busy",
            "com.alice:mixer@1#in",
            "host:out",
            "host:master#in",
            "bus:Cue",
            "node:1",
            "interface:",
            "interface:com.alice:mixer#in",
            "interface:com.alice.mixer#in",
            "interface:com.alice:mixer@0#in",
            "interface:com.alice:mixer@1#",
            "None",
        ] {
            let refused = text.parse::<Target>().unwrap_err();
            assert_eq!(refused, InvalidTarget::Unknown(text.to_owned()));
        }
        let refused = read(r#""mixer""#).unwrap_err();
        assert!(refused.contains(r#""mixer" is nothing to connect a port to"#));
        assert!(refused.contains(r#""com.alice.mixer""#), "{refused}");
    }

    #[test]
    fn free_is_for_modules_and_interfaces_and_an_interface_needs_a_port() {
        for text in ["host:master?free", "bus:cue?free", "none?free"] {
            let refused = text.parse::<Target>().unwrap_err();
            assert_eq!(refused, InvalidTarget::NeverFree(text.to_owned()));
        }
        for text in [
            "interface:com.alice:mixer@1",
            "interface:com.alice:mixer@1?free",
        ] {
            let refused = text.parse::<Target>().unwrap_err();
            assert_eq!(refused, InvalidTarget::NoPort(text.to_owned()));
        }
    }

    #[test]
    fn a_port_names_one_target_a_list_or_a_first_choice() {
        assert_eq!(read(r#""host:master""#), Ok(all(&["host:master"])));
        assert_eq!(read(r#""none""#), Ok(all(&["none"])));
        assert_eq!(
            read(r#"["host:master", "com.alice.mixer"]"#),
            Ok(all(&["host:master", "com.alice.mixer"]))
        );
        assert_eq!(
            read(r#"{ firstOf = ["com.alice.mixer"], else = ["host:monitor", "bus:cue"] }"#),
            Ok(Connect::FirstOf {
                first_of: vec![target("com.alice.mixer")],
                otherwise: vec![target("host:monitor"), target("bus:cue")],
            })
        );
        assert_eq!(
            read(r#"{ firstOf = ["com.alice.mixer"] }"#),
            Ok(Connect::FirstOf {
                first_of: vec![target("com.alice.mixer")],
                otherwise: Vec::new(),
            })
        );
        assert!(read(r#"{ firstOf = ["com.alice.mixer"], else = ["none"] }"#).is_ok());
    }

    #[test]
    fn anything_else_is_refused_with_what_is_wrong_with_it() {
        let many = |count: usize| {
            let targets: Vec<_> = (0..count).map(|bus| format!("\"bus:b{bus}\"")).collect();
            format!("[{}]", targets.join(", "))
        };
        assert!(read(&many(MAX_TARGETS)).is_ok());
        for (connect, problem) in [
            ("[]", "`connect` is an empty list"),
            ("{ firstOf = [] }", "`firstOf` is an empty list"),
            (
                r#"{ firstOf = ["host:master"], else = [] }"#,
                "`else` is an empty list",
            ),
            (r#"{ else = ["host:master"] }"#, "missing field `firstOf`"),
            (
                r#"{ firstOf = ["host:master"], or = ["bus:cue"] }"#,
                "unknown field `or`",
            ),
            (r#"{ firstOf = "host:master" }"#, "expected a sequence"),
            (
                r#"["none", "host:master"]"#,
                "`connect` has \"none\" next to",
            ),
            (
                r#"{ firstOf = ["none"], else = ["host:master"] }"#,
                "`firstOf` has \"none\"",
            ),
            (
                r#"["bus:cue", "host:master", "bus:cue"]"#,
                "`connect` has bus:cue twice",
            ),
            (
                &many(MAX_TARGETS + 1),
                "`connect` has 51, and 50 is the most",
            ),
            ("1", "expected a target such as \"host:monitor\", a list"),
            ("[1]", "expected a string"),
            ("true", "expected a target"),
            (r#"[["host:master"]]"#, "expected a string"),
        ] {
            let refused = read(connect).unwrap_err();
            assert!(refused.contains(problem), "{connect}: {refused}");
        }
    }

    #[test]
    fn it_is_the_same_after_a_trip_through_json() {
        for connect in [
            r#""com.alice.mixer#in?free""#,
            r#"["host:master", "interface:com.alice:mixer@1#in?free"]"#,
            r#"{ firstOf = ["com.alice.mixer"], else = ["none"] }"#,
            r#"{ firstOf = ["com.alice.mixer"] }"#,
        ] {
            let connect = read(connect).unwrap();
            let json = serde_json::to_string(&connect).unwrap();
            assert_eq!(serde_json::from_str::<Connect>(&json).unwrap(), connect);
        }
    }
}
