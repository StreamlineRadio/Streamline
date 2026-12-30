use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::module_id::is_id_part;

/// How many named buses a layout can have. The engine adds each of them up in every block, also
/// when nothing goes into it.
pub const MAX_NAMED_BUSES: usize = 8;

/// A node of the app itself that a connection can go to: `host:master`, `host:monitor` or
/// `bus:<name>`. It has this name in every graph that it is in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HostNode {
    /// What the encoders get.
    Master,
    /// What the Local Outputs play.
    Monitor,
    Bus(BusName),
}

/// The name of a bus, such as `cue`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BusName(String);

#[derive(Debug, PartialEq, thiserror::Error)]
#[error(
    "{0:?} is not a node of the app, which are \"host:master\", \"host:monitor\" and a bus such as \
     \"bus:cue\": a name in lowercase letters, digits and hyphens, {max} characters at most",
    max = BusName::MAX_LENGTH
)]
pub struct InvalidHostNode(pub String);

#[derive(Debug, PartialEq, thiserror::Error)]
#[error(
    "{0:?} is not the name of a bus, such as \"cue\": lowercase letters, digits and hyphens, \
     without a hyphen at the start or the end, {max} characters at most",
    max = BusName::MAX_LENGTH
)]
pub struct InvalidBusName(pub String);

impl BusName {
    pub const MAX_LENGTH: usize = 32;
}

impl FromStr for BusName {
    type Err = InvalidBusName;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.len() <= Self::MAX_LENGTH && is_id_part(text) {
            Ok(BusName(text.to_owned()))
        } else {
            Err(InvalidBusName(text.to_owned()))
        }
    }
}

impl TryFrom<String> for BusName {
    type Error = InvalidBusName;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<BusName> for String {
    fn from(name: BusName) -> Self {
        name.0
    }
}

impl fmt::Display for BusName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for HostNode {
    type Err = InvalidHostNode;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let node = match text.split_once(':') {
            Some(("host", "master")) => Some(HostNode::Master),
            Some(("host", "monitor")) => Some(HostNode::Monitor),
            Some(("bus", name)) => name.parse().ok().map(HostNode::Bus),
            _ => None,
        };
        node.ok_or_else(|| InvalidHostNode(text.to_owned()))
    }
}

impl fmt::Display for HostNode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostNode::Master => formatter.write_str("host:master"),
            HostNode::Monitor => formatter.write_str("host:monitor"),
            HostNode::Bus(name) => write!(formatter, "bus:{name}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_has_the_name_that_it_is_read_from() {
        let longest = format!("bus:{}", "a".repeat(BusName::MAX_LENGTH));
        for (text, node) in [
            ("host:master", HostNode::Master),
            ("host:monitor", HostNode::Monitor),
            ("bus:cue", HostNode::Bus("cue".parse().unwrap())),
            ("bus:studio-2", HostNode::Bus("studio-2".parse().unwrap())),
            (&longest, HostNode::Bus(longest[4..].parse().unwrap())),
        ] {
            assert_eq!(text.parse(), Ok(node.clone()));
            assert_eq!(node.to_string(), text);
        }
    }

    #[test]
    fn a_text_that_is_not_a_node_of_the_app_is_refused() {
        let too_long = format!("bus:{}", "a".repeat(BusName::MAX_LENGTH + 1));
        for text in [
            "",
            "host",
            "host:",
            "host:out",
            "Host:master",
            "host:master ",
            "host:master?free",
            "master",
            "bus",
            "bus:",
            "bus:Cue",
            "bus:my bus",
            "bus:my_bus",
            "bus:-cue",
            "bus:cue-",
            "bus:cue#left",
            "bus:cue?free",
            "bus:bus:cue",
            "bus:café",
            "com.alice.mixer",
            &too_long,
        ] {
            assert_eq!(
                text.parse::<HostNode>(),
                Err(InvalidHostNode(text.to_owned()))
            );
        }
    }

    #[test]
    fn the_name_of_a_bus_is_refused_with_what_it_can_be() {
        let refused = "My bus".parse::<BusName>().unwrap_err();

        assert_eq!(refused, InvalidBusName("My bus".to_owned()));
        assert!(refused.to_string().contains("32 characters at most"));
    }
}
