use crate::{
    config::{Action, Command, Config, Device, Ieee, Network},
    znp::{self, ApplicationMessage, ENDPOINT, Incoming, NetworkState, Session, SourceAddress},
};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    time::{Duration, Instant},
};

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const DEVICE_RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PRESS_AGE: Duration = Duration::from_secs(2);
const DUPLICATE_WINDOW: Duration = Duration::from_secs(2);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(45);
const STATE_REPORT_WINDOW: Duration = Duration::from_secs(5);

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
    StateChanged { source: String, on: bool },
    Confirmed(Action),
    Failed(Action, String),
}

#[derive(Default)]
struct ReportState {
    on: Option<bool>,
    initialized_through: u64,
    expected: VecDeque<(u64, Command, Instant)>,
}

impl ReportState {
    fn expire(&mut self) {
        self.expected
            .retain(|&(_, _, sent)| sent.elapsed() < STATE_REPORT_WINDOW);
    }

    fn sent(&mut self, command: Command, after: u64) {
        self.expire();
        self.expected.push_back((after, command, Instant::now()));
    }

    fn changed(&mut self, sequence: u64, on: bool) -> bool {
        if sequence <= self.initialized_through {
            return false;
        }
        self.expire();
        let previous = self.on.replace(on);
        if previous == Some(on) {
            return false;
        }
        // Reports already received before a send can still be queued behind the button press.
        while let Some(&(after, command, _)) = self.expected.front()
            && sequence > after
        {
            self.expected.pop_front();
            if command == Command::Toggle || (command == Command::On) == on {
                return false;
            }
        }
        previous.is_some()
    }
}

enum AddressResolution {
    Verified(u16),
    Unavailable(String),
}

struct PendingDelivery {
    action: Action,
    after: u64,
    transaction: u8,
    started: Instant,
}

pub struct Radio<T> {
    session: Session<T>,
    transaction: u8,
    timeout: Duration,
    device_timeout: Duration,
    states: BTreeMap<Device, ReportState>,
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
            states: BTreeMap::new(),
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

    pub fn initialize_states(
        &mut self,
        config: &Config,
        running: &impl Fn() -> bool,
    ) -> Result<(), String> {
        self.states.clear();
        for source in config.state_sources() {
            let on = match self.resolve_address(source.ieee, running)? {
                AddressResolution::Verified(address) => {
                    self.read_state(source, address, running)?
                }
                AddressResolution::Unavailable(_) => None,
            };
            self.states.insert(
                source,
                ReportState {
                    on,
                    initialized_through: self.session.watermark(),
                    ..ReportState::default()
                },
            );
        }
        Ok(())
    }

    fn read_state(
        &mut self,
        source: Device,
        address: u16,
        running: &impl Fn() -> bool,
    ) -> Result<Option<bool>, String> {
        let transaction = self.next_transaction();
        let after = self.session.watermark();
        let packet = znp::on_off_read_request(address, source.endpoint, transaction);
        let status = self.session.request(4, 1, &packet, running)?;
        if status.first() != Some(&0) {
            return Ok(None);
        }
        let state = |frame: &znp::Frame| {
            let message = ApplicationMessage::parse(frame)?;
            let matches = match message.address {
                SourceAddress::Short(value) => value == address,
                SourceAddress::Extended(ieee) => ieee == source.ieee,
            };
            (matches && message.endpoint == source.endpoint)
                .then(|| message.on_off_read(transaction))
                .flatten()
        };
        let found = self
            .session
            .wait(after, self.device_timeout, running, |frame| {
                state(frame).is_some()
            })?;
        Ok(found.as_ref().and_then(state))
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
        if let Some((sequence, frame)) = self.session.next_sequenced_event(MAX_PRESS_AGE) {
            let Some(incoming) = Incoming::parse(&frame) else {
                return self.handle_state_report(config, sequence, &frame, running, &mut report);
            };
            let Some(device) = self.source_device(incoming.address, incoming.endpoint, running)?
            else {
                return Ok(());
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
            let actions = config.actions(device, incoming.command);
            let result = self.dispatch(actions, running, &mut report);
            if !actions.is_empty() {
                recent.finished(device, incoming);
            }
            result?;
        } else {
            self.session.poll()?;
        }
        Ok(())
    }

    fn source_device(
        &mut self,
        address: SourceAddress,
        endpoint: u8,
        running: &impl Fn() -> bool,
    ) -> Result<Option<Device>, String> {
        let ieee = match address {
            SourceAddress::Extended(ieee) => Some(ieee),
            SourceAddress::Short(address) => {
                let response = self
                    .session
                    .request(7, 0x41, &address.to_le_bytes(), running)?;
                znp::ieee(&response)
            }
        };
        Ok(ieee.map(|ieee| Device { ieee, endpoint }))
    }

    fn handle_state_report(
        &mut self,
        config: &Config,
        sequence: u64,
        frame: &znp::Frame,
        running: &impl Fn() -> bool,
        report: &mut impl FnMut(Event),
    ) -> Result<(), String> {
        if self.states.is_empty() {
            return Ok(());
        }
        let Some(message) = ApplicationMessage::parse(frame) else {
            return Ok(());
        };
        let Some(on) = message.on_off_report() else {
            return Ok(());
        };
        let Some(device) = self.source_device(message.address, message.endpoint, running)? else {
            return Ok(());
        };
        if self
            .states
            .get_mut(&device)
            .is_some_and(|state| state.changed(sequence, on))
        {
            report(Event::StateChanged {
                source: config.name(device).unwrap_or("device").to_string(),
                on,
            });
            self.dispatch(config.state_actions(device), running, report)?;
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

    fn resolve_address(
        &mut self,
        target: Ieee,
        running: &impl Fn() -> bool,
    ) -> Result<AddressResolution, String> {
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
                return Ok(AddressResolution::Unavailable(error));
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
        Ok(verified.map_or_else(
            || {
                AddressResolution::Unavailable(
                    "no verified short address for plug; command dropped".into(),
                )
            },
            AddressResolution::Verified,
        ))
    }

    fn next_transaction(&mut self) -> u8 {
        self.transaction = self.transaction.wrapping_add(1);
        self.transaction
    }

    fn dispatch(
        &mut self,
        actions: &[Action],
        running: &impl Fn() -> bool,
        report: &mut impl FnMut(Event),
    ) -> Result<(), String> {
        // AF confirmations identify a transaction with one byte. Never reuse an outstanding ID.
        for batch in actions.chunks(usize::from(u8::MAX)) {
            self.dispatch_batch(batch, running, report)?;
        }
        Ok(())
    }

    fn dispatch_batch(
        &mut self,
        actions: &[Action],
        running: &impl Fn() -> bool,
        report: &mut impl FnMut(Event),
    ) -> Result<(), String> {
        let mut resolved = Vec::with_capacity(actions.len());
        for &action in actions {
            match self.resolve_address(action.target.ieee, running) {
                Ok(AddressResolution::Verified(address)) => resolved.push((action, address)),
                Ok(AddressResolution::Unavailable(error)) => report(Event::Failed(action, error)),
                Err(error) => {
                    report(Event::Failed(action, error.clone()));
                    return Err(error);
                }
            }
        }
        let mut pending = Vec::with_capacity(resolved.len());
        let mut fault = None;
        for (action, address) in resolved {
            match self.enqueue(action, address, running) {
                Ok(Ok(delivery)) => pending.push(delivery),
                Ok(Err(reason)) => report(Event::Failed(action, reason)),
                Err(error) => {
                    report(Event::Failed(action, error.clone()));
                    fault = Some(error);
                    break;
                }
            }
        }
        for delivery in pending {
            match self.confirm(&delivery, running) {
                Ok(None) => report(Event::Confirmed(delivery.action)),
                Ok(Some(reason)) => report(Event::Failed(delivery.action, reason)),
                Err(error) => {
                    report(Event::Failed(delivery.action, error.clone()));
                    fault.get_or_insert(error);
                }
            }
        }
        fault.map_or(Ok(()), Err)
    }

    fn enqueue(
        &mut self,
        action: Action,
        address: u16,
        running: &impl Fn() -> bool,
    ) -> Result<Result<PendingDelivery, String>, String> {
        let transaction = self.next_transaction();
        let after = self.session.watermark();
        let started = Instant::now();
        let packet =
            znp::data_request(address, action.target.endpoint, transaction, action.command);
        let accepted = self
            .session
            .request(4, 1, &packet, running)
            .map_err(|error| format!("send outcome uncertain; no retry ({error})"))?;
        if let Err(error) = check_status(&accepted, "send rejected by dongle") {
            return Ok(Err(error));
        }
        if let Some(state) = self.states.get_mut(&action.target) {
            state.sent(action.command, after);
        }
        Ok(Ok(PendingDelivery {
            action,
            after,
            transaction,
            started,
        }))
    }

    fn confirm(
        &mut self,
        delivery: &PendingDelivery,
        running: &impl Fn() -> bool,
    ) -> Result<Option<String>, String> {
        let confirmation = self
            .session
            .wait(
                delivery.after,
                self.device_timeout
                    .saturating_sub(delivery.started.elapsed()),
                running,
                |frame| {
                    frame.is(0x44, 0x80)
                        && frame.data.get(1..) == Some(&[ENDPOINT, delivery.transaction])
                },
            )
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
