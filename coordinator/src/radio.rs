use crate::{
    config::{Action, Command, Config, Device, Ieee, Network},
    znp::{self, ENDPOINT, Incoming, NetworkState, Session, SourceAddress},
};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    time::{Duration, Instant},
};

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const DEVICE_RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PRESS_AGE: Duration = Duration::from_secs(2);
const DUPLICATE_WINDOW: Duration = Duration::from_secs(2);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Default)]
pub struct RecentPresses(BTreeMap<(Device, u8, Command), Instant>);

impl RecentPresses {
    fn accepts(&mut self, device: Device, incoming: Incoming) -> bool {
        let now = Instant::now();
        self.0
            .retain(|_, at| now.duration_since(*at) < DUPLICATE_WINDOW);
        let entry = self.0.entry((device, incoming.sequence, incoming.command));
        if let std::collections::btree_map::Entry::Vacant(entry) = entry {
            entry.insert(now);
            true
        } else {
            false
        }
    }

    fn finished(&mut self, device: Device, incoming: Incoming) {
        self.0.insert(
            (device, incoming.sequence, incoming.command),
            Instant::now(),
        );
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Event {
    Press { source: String, command: Command },
    Confirmed(Action),
    Failed(Action, String),
}

pub struct Radio<T> {
    session: Session<T>,
    transaction: u8,
    timeout: Duration,
    device_timeout: Duration,
}

impl<T: Read + Write> Radio<T> {
    pub fn new(wire: T) -> Self {
        Self {
            device_timeout: DEVICE_RESPONSE_TIMEOUT,
            ..Self::with_timeout(wire, REQUEST_TIMEOUT)
        }
    }

    pub fn with_timeout(wire: T, timeout: Duration) -> Self {
        Self {
            session: Session::new(wire, timeout),
            transaction: 0,
            timeout,
            device_timeout: timeout,
        }
    }

    pub fn identity(&mut self, running: &impl Fn() -> bool) -> Result<Ieee, String> {
        let data = self.session.request(7, 0, &[], running)?;
        check_status(&data, "read coordinator IEEE")?;
        znp::ieee(&data[1..]).ok_or_else(|| "invalid coordinator IEEE reply".into())
    }

    fn network(&mut self, running: &impl Fn() -> bool) -> Result<NetworkState, String> {
        let data = self.session.request(5, 0x50, &[], running)?;
        NetworkState::parse(&data).ok_or_else(|| "invalid network information".into())
    }

    pub fn prepare(
        &mut self,
        expected: Network,
        running: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if self.identity(running)? != expected.coordinator_ieee {
            return Err("coordinator IEEE differs from config.json".into());
        }
        let observed = self.network(running)?;
        if !observed.matches(expected) {
            return Err("commissioned network differs from config.json".into());
        }
        if !observed.active {
            let nib = self.session.request(1, 0x13, &[0x21, 0], running)?;
            if znp::le16(&nib).unwrap_or(0) == 0 {
                return Err("no saved network; use Configurator".into());
            }
            let startup = self.session.request(1, 8, &[3, 0, 0], running)?;
            if startup != [0, 1, 0] {
                return Err(
                    "unsafe or unreadable startup option; inspect with Configurator".into(),
                );
            }
            let after = self.session.watermark();
            let status =
                self.session
                    .request_with_timeout(5, 0x40, &[0, 0], STARTUP_TIMEOUT, running)?;
            // Startup result 0 means restored, 1 means a new network, 2 means failure.
            check_status(&status, "restore saved network")?;
            let notification = self
                .session
                .wait(after, STARTUP_TIMEOUT, running, |frame| {
                    frame.is(0x45, 0xc0) && frame.data == [9]
                })?;
            if notification.is_none() {
                return Err("coordinator did not report the saved network active".into());
            }
            self.check_active(expected, running)?;
        }
        let status = self.session.request(4, 0, znp::REGISTER, running)?;
        if status != [0] {
            // Python may already have registered this endpoint on the same dongle.
            let after = self.session.watermark();
            let reply = self
                .session
                .request(5, 4, &[0, 0, 0, 0, ENDPOINT], running)?;
            check_status(&reply, "inspect coordinator endpoint")?;
            let found = self.session.wait(after, self.timeout, running, |frame| {
                frame.is(0x45, 0x84) && frame.data.starts_with(&[0, 0])
            })?;
            if !found.is_some_and(|frame| znp::supports_on_off(&frame.data)) {
                return Err(format!(
                    "endpoint registration failed ({status:02x?}); no compatible endpoint"
                ));
            }
        }
        self.session.clear();
        Ok(())
    }

    pub fn check_active(
        &mut self,
        expected: Network,
        running: &impl Fn() -> bool,
    ) -> Result<(), String> {
        let observed = self.network(running)?;
        if observed.active && observed.matches(expected) {
            Ok(())
        } else {
            Err("saved network is no longer active or has changed".into())
        }
    }

    pub fn step(
        &mut self,
        config: &Config,
        recent: &mut RecentPresses,
        running: &impl Fn() -> bool,
        mut report: impl FnMut(Event),
    ) -> Result<(), String> {
        if !running() {
            return Ok(());
        }
        if let Some(frame) = self.session.next_event(MAX_PRESS_AGE) {
            let Some(incoming) = Incoming::parse(&frame) else {
                return Ok(());
            };
            let ieee = match incoming.address {
                SourceAddress::Extended(ieee) => Some(ieee),
                SourceAddress::Short(address) => {
                    let response =
                        self.session
                            .request(7, 0x41, &address.to_le_bytes(), running)?;
                    znp::ieee(&response)
                }
            };
            let Some(ieee) = ieee else { return Ok(()) };
            let device = Device {
                ieee,
                endpoint: incoming.endpoint,
            };
            let Some(name) = config.name(device) else {
                return Ok(());
            };
            if !recent.accepts(device, incoming) {
                return Ok(());
            }
            report(Event::Press {
                source: name.to_string(),
                command: incoming.command,
            });
            if let Some(action) = config.action(device, incoming.command) {
                let outcome = self.deliver(action, running);
                recent.finished(device, incoming);
                match outcome {
                    Ok(None) => report(Event::Confirmed(action)),
                    Ok(Some(reason)) => report(Event::Failed(action, reason)),
                    Err(error) => {
                        report(Event::Failed(action, error.clone()));
                        return Err(error);
                    }
                }
            }
        } else {
            self.session.poll()?;
        }
        Ok(())
    }

    pub fn serial(&mut self) -> &mut T {
        self.session.serial()
    }

    fn verify_address(
        &mut self,
        target: Ieee,
        address: u16,
        running: &impl Fn() -> bool,
    ) -> Result<bool, String> {
        let [low, high] = address.to_le_bytes();
        let after = self.session.watermark();
        let status = self.session.request(5, 1, &[low, high, 0, 0], running)?;
        if status.first() != Some(&0) {
            return Ok(false);
        }
        let found = self
            .session
            .wait(after, self.device_timeout, running, |frame| {
                frame.is(0x45, 0x81)
                    && znp::le16(frame.data.get(9..).unwrap_or_default()) == Some(address)
            })?;
        Ok(
            found.and_then(|frame| znp::network_address_response(&frame.data, target))
                == Some(address),
        )
    }

    fn deliver(
        &mut self,
        action: Action,
        running: &impl Fn() -> bool,
    ) -> Result<Option<String>, String> {
        let target = action.target.ieee;
        let known = self
            .session
            .request(7, 0x40, &target.0.to_le_bytes(), running)?;
        let known = znp::device_short_address(&known);
        // A sleepy child may be reachable by unicast even when nobody answers discovery.
        let verified = if let Some(address) = known
            && self.verify_address(target, address, running)?
        {
            Some(address)
        } else {
            let after = self.session.watermark();
            let request = znp::network_address_request(target);
            let response = self.session.request(5, 0, &request, running)?;
            if let Err(error) = check_status(&response, "resolve plug address") {
                return Ok(Some(error));
            }
            let found = self.session.wait(after, self.timeout, running, |frame| {
                frame.is(0x45, 0x80)
                    && znp::ieee(frame.data.get(1..).unwrap_or_default()) == Some(target)
            })?;
            let discovered =
                found.and_then(|frame| znp::network_address_response(&frame.data, target));
            match discovered {
                Some(address)
                    if Some(address) != known
                        && self.verify_address(target, address, running)? =>
                {
                    Some(address)
                }
                _ => None,
            }
        };
        let Some(address) = verified else {
            return Ok(Some(
                "no verified short address for plug; command dropped".into(),
            ));
        };
        self.transaction = self.transaction.wrapping_add(1);
        let transaction = self.transaction;
        let after = self.session.watermark();
        let packet =
            znp::data_request(address, action.target.endpoint, transaction, action.command);
        let accepted = self
            .session
            .request(4, 1, &packet, running)
            .map_err(|error| format!("send outcome uncertain; no retry ({error})"))?;
        if let Err(error) = check_status(&accepted, "send rejected by dongle") {
            return Ok(Some(error));
        }
        let confirmation = self
            .session
            .wait(after, self.device_timeout, running, |frame| {
                frame.is(0x44, 0x80) && frame.data.get(1..) == Some(&[ENDPOINT, transaction])
            })
            .map_err(|error| format!("delivery uncertain; no retry ({error})"))?;
        let Some(confirmation) = confirmation else {
            return Err("delivery confirmation timed out; no retry".into());
        };
        Ok(check_status(&confirmation.data, "Zigbee delivery failed; no retry").err())
    }
}

fn check_status(bytes: &[u8], operation: &str) -> Result<(), String> {
    match bytes.first() {
        Some(0) => Ok(()),
        Some(status) => Err(format!("{operation}: status 0x{status:02x}")),
        None => Err(format!("{operation}: missing status")),
    }
}
