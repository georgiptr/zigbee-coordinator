use serde::{Deserialize, Deserializer, de};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::Ipv4Addr,
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Ieee(pub u64);

impl fmt::Display for Ieee {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(output, "{:016x}", self.0)
    }
}

impl<'de> Deserialize<'de> for Ieee {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let text = String::deserialize(input)?;
        if text.len() != 16 || !text.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return Err(de::Error::custom(
                "expected a 16-digit hexadecimal IEEE address",
            ));
        }
        let number = u64::from_str_radix(&text, 16).map_err(de::Error::custom)?;
        Ok(Self(number))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Usb {
    pub vid: u16,
    pub pid: u16,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Network {
    pub coordinator_ieee: Ieee,
    pub extended_pan_id: Ieee,
    pub pan_id: u16,
    pub channel: u8,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub ieee: Ieee,
    pub endpoint: u8,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedDevice {
    ieee: Ieee,
    endpoint: u8,
    name: Option<String>,
}

impl NamedDevice {
    fn address(&self) -> Device {
        Device {
            ieee: self.ieee,
            endpoint: self.endpoint,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
#[serde(rename_all = "lowercase")]
pub enum Command {
    Off = 0,
    On = 1,
    Toggle = 2,
}

impl Command {
    pub fn from_id(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::On),
            2 => Some(Self::Toggle),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Action {
    pub target: Device,
    pub command: Command,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
enum Trigger {
    Off,
    On,
    Toggle,
    StateChange,
}

impl From<Command> for Trigger {
    fn from(command: Command) -> Self {
        match command {
            Command::Off => Self::Off,
            Command::On => Self::On,
            Command::Toggle => Self::Toggle,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    source: String,
    command: Trigger,
    target: Targets,
    send: Command,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Targets {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    schema: u8,
    coordinator_usb: Usb,
    network: Network,
    #[serde(default)]
    listen_only: bool,
    remote_listen: Option<Ipv4Addr>,
    devices: BTreeMap<String, NamedDevice>,
    rules: Vec<Rule>,
}

#[derive(Debug)]
pub struct Config {
    pub usb: Usb,
    pub network: Network,
    pub listen_only: bool,
    pub remote_listen: Option<Ipv4Addr>,
    names: BTreeMap<Device, String>,
    rules: BTreeMap<(Device, Trigger), Vec<Action>>,
}

impl Config {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > 128 * 1024 {
            return Err("config.json exceeds 128 KiB".into());
        }
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let file: FileConfig = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if file.schema != 1 {
            return Err(format!("unsupported config schema {}", file.schema));
        }
        if file.coordinator_usb.vid == 0 || file.coordinator_usb.pid == 0 {
            return Err("USB VID and PID must be nonzero".into());
        }
        if file.remote_listen.is_some_and(|address| {
            address.is_unspecified() || address.is_broadcast() || address.is_multicast()
        }) {
            return Err("remote_listen must be a specific IPv4 address".into());
        }
        let network = file.network;
        if !valid_ieee(network.coordinator_ieee)
            || !valid_ieee(network.extended_pan_id)
            || network.pan_id == u16::MAX
            || !(11..=26).contains(&network.channel)
        {
            return Err("invalid commissioned network identity".into());
        }
        let mut names = BTreeMap::new();
        let mut labels = BTreeSet::new();
        for (alias, entry) in &file.devices {
            let device = entry.address();
            let label = entry.name.as_deref().unwrap_or(alias).trim();
            if alias.trim().is_empty()
                || label.is_empty()
                || label.chars().any(char::is_control)
                || !valid_ieee(device.ieee)
                || device.ieee == network.coordinator_ieee
                || !(1..=240).contains(&device.endpoint)
                || !labels.insert(label.to_lowercase())
                || names.insert(device, label.to_string()).is_some()
            {
                return Err(format!(
                    "invalid or duplicate device endpoint or name {alias:?}"
                ));
            }
        }
        let mut rules = BTreeMap::new();
        for rule in file.rules {
            let resolve = |name: &str| {
                file.devices
                    .get(name)
                    .map(NamedDevice::address)
                    .ok_or_else(|| format!("rule references unknown device {name:?}"))
            };
            let source = resolve(&rule.source)?;
            let targets = match &rule.target {
                Targets::One(name) => std::slice::from_ref(name),
                Targets::Many(names) => names.as_slice(),
            };
            if targets.is_empty() {
                return Err(format!("rule for {:?} requires a target", rule.source));
            }
            let mut seen = BTreeSet::new();
            let mut actions = Vec::with_capacity(targets.len());
            for name in targets {
                let target = resolve(name)?;
                if source.ieee == target.ieee {
                    return Err(format!(
                        "rule sends back to source device {:?}",
                        rule.source
                    ));
                }
                if !seen.insert(target) {
                    return Err(format!("duplicate target {name:?} for {:?}", rule.source));
                }
                actions.push(Action {
                    target,
                    command: rule.send,
                });
            }
            if rules.insert((source, rule.command), actions).is_some() {
                return Err(format!(
                    "duplicate rule for {} {:?}",
                    rule.source, rule.command
                ));
            }
        }
        Ok(Self {
            usb: file.coordinator_usb,
            network,
            listen_only: file.listen_only,
            remote_listen: file.remote_listen,
            names,
            rules,
        })
    }

    pub fn name(&self, device: Device) -> Option<&str> {
        self.names.get(&device).map(String::as_str)
    }

    pub fn actions(&self, source: Device, command: Command) -> &[Action] {
        self.trigger_actions(source, command.into())
    }

    pub fn state_actions(&self, source: Device) -> &[Action] {
        self.trigger_actions(source, Trigger::StateChange)
    }

    pub fn state_sources(&self) -> impl Iterator<Item = Device> + '_ {
        self.rules
            .keys()
            .filter_map(|&(source, trigger)| (trigger == Trigger::StateChange).then_some(source))
    }

    fn trigger_actions(&self, source: Device, trigger: Trigger) -> &[Action] {
        if self.listen_only {
            return &[];
        }
        self.rules
            .get(&(source, trigger))
            .map_or(&[], Vec::as_slice)
    }
}

pub fn valid_ieee(value: Ieee) -> bool {
    value.0 != 0 && value.0 != u64::MAX
}
