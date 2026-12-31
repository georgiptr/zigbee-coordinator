use std::{
    cell::RefCell,
    collections::VecDeque,
    io::{self, Read, Write},
    rc::Rc,
    time::{Duration, Instant},
};
use zigbee_coordinator::{
    config::{Action, Command, Config, Device, Ieee},
    control::{Control, Input, Mode},
    radio::{Event, Radio, RecentPresses},
    znp::{self, Decoder, Frame, Incoming, NetworkState, Session, SourceAddress},
};

const EXAMPLE: &str = include_str!("../config.example.json");
const COORDINATOR: Ieee = Ieee(0x0011223344556600);
const BUTTON: Ieee = Ieee(0x0011223344556601);
const IKEA: Ieee = Ieee(0x0011223344556603);
const SONOFF: Ieee = Ieee(0x0011223344556604);
const TIMEOUT: Duration = Duration::from_millis(2);

fn config() -> Config {
    Config::parse(EXAMPLE.replace("true", "false").as_bytes()).unwrap()
}

#[test]
fn friendly_names_are_used_for_display_and_rules_keep_stable_aliases() {
    let sample = EXAMPLE
        .replace(
            "\"button1\": {",
            "\"button1\": { \"name\": \"Desk button\",",
        )
        .replace(
            "\"plug_lamp\": {",
            "\"plug_lamp\": { \"name\": \"Kitchen lamp\",",
        )
        .replace("true", "false");
    let named = Config::parse(sample.as_bytes()).unwrap();
    assert_eq!(named.name(device(BUTTON)), Some("Desk button"));
    assert_eq!(named.name(device(IKEA)), Some("Kitchen lamp"));
    assert_eq!(
        named.actions(device(BUTTON), Command::Toggle),
        config().actions(device(BUTTON), Command::Toggle)
    );
    assert!(Config::parse(sample.replace("Desk button", " ").as_bytes()).is_err());
    let with_remote = sample.replace(
        "\"schema\": 1,",
        "\"schema\": 1, \"remote_listen\": \"127.0.0.1\",",
    );
    assert_eq!(
        Config::parse(with_remote.as_bytes()).unwrap().remote_listen,
        Some(std::net::Ipv4Addr::LOCALHOST)
    );
    assert!(Config::parse(with_remote.replace("127.0.0.1", "0.0.0.0").as_bytes()).is_err());
    assert!(Config::parse(sample.replace("Desk button", "kitchen lamp").as_bytes()).is_err());
}

fn device(ieee: Ieee) -> Device {
    Device { ieee, endpoint: 1 }
}

fn network(state: u8) -> Vec<u8> {
    let mut bytes = vec![0, 0, state, 0x34, 0x12, 0, 0];
    bytes.extend_from_slice(&0x001122334455eeffu64.to_le_bytes());
    bytes.extend_from_slice(&[0; 8]);
    bytes.push(20);
    bytes
}

fn incoming(sequence: u8, command: Command) -> Frame {
    Frame::new(
        0x44,
        0x81,
        [
            0,
            0,
            6,
            0,
            0x34,
            0x12,
            1,
            1,
            0,
            90,
            0,
            0,
            0,
            0,
            0,
            0,
            3,
            0x11,
            sequence,
            command as u8,
        ],
    )
}

fn extended(sequence: u8, command: Command) -> Frame {
    let mut bytes = vec![0, 0, 6, 0, 3];
    bytes.extend_from_slice(&BUTTON.0.to_le_bytes());
    bytes.extend_from_slice(&[
        1,
        0x34,
        0x12,
        1,
        0,
        90,
        0,
        0,
        0,
        0,
        0,
        0,
        3,
        0,
        0x11,
        sequence,
        command as u8,
    ]);
    Frame::new(0x44, 0x82, bytes)
}

fn on_off_message(source: Ieee, zcl: &[u8]) -> Frame {
    let mut frame = extended(0, Command::Off);
    frame.data[5..13].copy_from_slice(&source.0.to_le_bytes());
    frame.data[25..27].copy_from_slice(&(zcl.len() as u16).to_le_bytes());
    frame.data.truncate(27);
    frame.data.extend_from_slice(zcl);
    frame
}

fn endpoint_descriptor() -> Vec<u8> {
    vec![0, 0, 0, 0, 0, 12, 1, 4, 1, 5, 0, 0, 1, 6, 0, 1, 6, 0]
}

#[test]
fn configured_gestures_have_explicit_targets_and_hold_has_no_action() {
    let live = config();
    let single = Action {
        target: device(IKEA),
        command: Command::Toggle,
    };
    let double = Action {
        target: device(SONOFF),
        command: Command::Toggle,
    };
    for address in [BUTTON, Ieee(BUTTON.0 + 1)] {
        assert_eq!(live.actions(device(address), Command::Toggle), &[single]);
        assert_eq!(live.actions(device(address), Command::On), &[double]);
        assert!(live.actions(device(address), Command::Off).is_empty());
    }
    assert_eq!(
        live.actions(
            Device {
                ieee: BUTTON,
                endpoint: 2
            },
            Command::On
        ),
        &[]
    );
    let mut with_bom = b"\xef\xbb\xbf".to_vec();
    with_bom.extend_from_slice(EXAMPLE.as_bytes());
    let listen = Config::parse(&with_bom).unwrap();
    assert!(listen.listen_only);
    assert!(listen.actions(device(BUTTON), Command::On).is_empty());
    assert_eq!(BUTTON.to_string(), "0011223344556601");
}

#[test]
fn malformed_or_ambiguous_configuration_fails_before_radio_use() {
    let assert_invalid = |from, to, reason| {
        let error = Config::parse(EXAMPLE.replace(from, to).as_bytes()).unwrap_err();
        assert!(error.contains(reason), "{error}");
    };
    assert_invalid("\"schema\": 1", "\"schema\": 2", "schema");
    assert_invalid("\"vid\": 4292", "\"vid\": 0", "VID");
    assert_invalid("\"channel\": 20", "\"channel\": 30", "network");
    assert_invalid("0011223344556600", "0000000000000000", "network");
    assert_invalid("001122334455eeff", "ffffffffffffffff", "network");
    assert_invalid("0011223344556601", "zz11223344556601", "16-digit");
    assert_invalid("0011223344556602", "0011223344556601", "duplicate");
    assert_invalid("0011223344556602", "0011223344556600", "invalid");
    assert_invalid("\"endpoint\": 1", "\"endpoint\": 0", "endpoint");
    assert_invalid("\"button1\"", "\"\"", "device endpoint");
    assert_invalid(
        "\"target\": \"plug_lamp\"",
        "\"target\": \"missing\"",
        "unknown device",
    );
    assert_invalid(
        "\"target\": \"plug_lamp\"",
        "\"target\": \"button1\"",
        "back to source",
    );
    assert_invalid(
        "\"target\": \"plug_lamp\"",
        "\"target\": []",
        "requires a target",
    );
    assert_invalid(
        "\"target\": \"plug_lamp\"",
        "\"target\": [\"plug_lamp\", \"plug_lamp\"]",
        "duplicate target",
    );
    assert_invalid(
        "\"command\": \"on\"",
        "\"command\": \"toggle\"",
        "duplicate rule",
    );
    assert_invalid(
        "\"send\": \"toggle\"",
        "\"send\": \"wrong\"",
        "unknown variant",
    );
    assert_invalid("\"channel\"", "\"unknown\"", "unknown field");
    assert!(
        Config::parse(&vec![0; 128 * 1024 + 1])
            .unwrap_err()
            .contains("128 KiB")
    );
}

#[test]
fn maintenance_sleep_and_exit_cancel_previous_radio_generations() {
    let control = Control::default();
    let (mode, first) = control.snapshot();
    assert_eq!(mode, Mode::Active);
    assert!(control.permits(first));
    control.apply(Input::Pause);
    assert!(!control.permits(first));
    let paused = control.snapshot();
    control.apply(Input::Sleep);
    assert_eq!(control.snapshot(), paused);
    control.apply(Input::Resume);
    assert_eq!(control.snapshot().0, Mode::Sleeping);
    control.apply(Input::Wake);
    assert_eq!(control.snapshot().0, Mode::Active);
    assert!(!control.permits(first));
    let generation = control.snapshot().1;
    control.wait(generation, Some(Duration::ZERO));
    control.apply(Input::Exit);
    control.wait(generation, None);
    control.apply(Input::Resume);
    assert_eq!(control.snapshot().0, Mode::Exit);
}

#[test]
fn decoder_recovers_from_noise_bad_checksum_and_fragmentation() {
    let frame = Frame::new(0x27, 0, []);
    let encoded = frame.encode().unwrap();
    assert_eq!(encoded, [0xfe, 0, 0x27, 0, 0x27]);
    let mut decoder = Decoder::default();
    assert!(decoder.feed(&[99, 0xfe]).is_empty());
    assert!(decoder.feed(&[251, 11, 0xfe, 0, 0x27, 0]).is_empty());
    assert_eq!(decoder.feed(&[0x27]), std::slice::from_ref(&frame));
    let mut damaged = encoded.clone();
    damaged[4] ^= 1;
    damaged.extend(&encoded);
    damaged.push(0xfe);
    assert_eq!(decoder.feed(&damaged), std::slice::from_ref(&frame));
    assert_eq!(decoder.feed(&encoded[1..]), [frame]);
    assert!(Frame::new(0, 0, [0; 251]).encode().is_err());
}

#[test]
fn accepts_only_unicast_zcl_on_off_commands_to_the_registered_endpoint() {
    assert_eq!(
        Incoming::parse(&incoming(4, Command::Off)).unwrap(),
        Incoming {
            address: SourceAddress::Short(0x1234),
            endpoint: 1,
            sequence: 4,
            command: Command::Off
        }
    );
    let ext = extended(5, Command::On);
    assert_eq!(
        Incoming::parse(&ext).unwrap().address,
        SourceAddress::Extended(BUTTON)
    );
    let mut short_ext = ext.clone();
    short_ext.data[4] = 2;
    short_ext.data[5..7].copy_from_slice(&0x1234u16.to_le_bytes());
    assert_eq!(
        Incoming::parse(&short_ext).unwrap().address,
        SourceAddress::Short(0x1234)
    );
    short_ext.data[4] = 0;
    assert_eq!(Incoming::parse(&short_ext), None);
    let frame = incoming(3, Command::Toggle);
    let mut with_trailer = frame.clone();
    with_trailer.data.extend([0x9d, 0xaa, 29]);
    assert_eq!(Incoming::parse(&with_trailer), Incoming::parse(&frame));
    with_trailer.data.pop();
    assert_eq!(Incoming::parse(&with_trailer), None);
    for length in 0..frame.data.len() {
        let truncated = Frame::new(frame.kind, frame.command, &frame.data[..length]);
        assert_eq!(Incoming::parse(&truncated), None);
    }
    for (index, value) in [
        (0, 1),
        (2, 8),
        (6, 0),
        (7, 2),
        (8, 1),
        (16, 2),
        (17, 0x19),
        (19, 255),
    ] {
        let mut wrong = frame.clone();
        wrong.data[index] = value;
        assert_eq!(Incoming::parse(&wrong), None);
    }
    assert_eq!(Incoming::parse(&Frame::new(0x45, 0x81, frame.data)), None);
}

#[test]
fn validates_network_descriptor_and_address_before_sending() {
    let expected = config().network;
    let active = NetworkState::parse(&network(9)).unwrap();
    assert!(active.active && active.matches(expected));
    let mut other = active;
    other.channel = 15;
    assert!(!other.matches(expected));
    assert!(NetworkState::parse(&network(0)).unwrap().matches(expected));
    assert!(NetworkState::parse(&[]).is_none());
    let mut descriptor = endpoint_descriptor();
    assert!(znp::supports_on_off(&descriptor));
    descriptor[16] = 3;
    assert!(!znp::supports_on_off(&descriptor));
    assert!(!znp::supports_on_off(&descriptor[..8]));
    descriptor[5] = 255;
    assert!(!znp::supports_on_off(&descriptor));
    let mut address = vec![0];
    address.extend_from_slice(&IKEA.0.to_le_bytes());
    address.extend_from_slice(&[0x88, 0x99]);
    assert_eq!(znp::network_address_response(&address, IKEA), Some(0x9988));
    assert_eq!(znp::network_address_response(&address, SONOFF), None);
    assert_eq!(znp::network_address_response(&[0x81], IKEA), None);
    address[9..].copy_from_slice(&[0xff, 0xff]);
    assert_eq!(znp::network_address_response(&address, IKEA), None);
    assert_eq!(
        znp::data_request(0x9988, 1, 23, Command::Toggle),
        [0x88, 0x99, 1, 1, 6, 0, 23, 0x10, 30, 3, 0x11, 23, 2]
    );
}

#[derive(Default)]
struct WireState {
    rx: VecDeque<u8>,
    tx: Vec<Frame>,
    responses: VecDeque<Vec<Frame>>,
    read_error: bool,
    write_error: bool,
}

#[derive(Clone, Default)]
struct Wire(Rc<RefCell<WireState>>);

impl Wire {
    fn feed(&self, frame: Frame) {
        self.0.borrow_mut().rx.extend(frame.encode().unwrap());
    }

    fn response(&self, subsystem: u8, command: u8, data: impl Into<Vec<u8>>, event: Option<Frame>) {
        let mut replies = vec![Frame::new(0x60 | subsystem, command, data)];
        replies.extend(event);
        self.0.borrow_mut().responses.push_back(replies);
    }

    fn identity(&self, identity: Ieee) {
        let mut response = vec![0];
        response.extend_from_slice(&identity.0.to_le_bytes());
        self.response(7, 0, response, None);
    }

    fn resolve_source(&self, identity: Ieee) {
        self.response(7, 0x41, identity.0.to_le_bytes(), None);
    }

    fn resolve_target(&self, identity: Ieee, short: u16) {
        self.known_target(0xfffe);
        self.discover_target(identity, short);
        self.verify_target(identity, short);
    }

    fn known_target(&self, short: u16) {
        self.response(7, 0x40, short.to_le_bytes(), None);
    }

    fn discover_target(&self, identity: Ieee, short: u16) {
        self.address_reply(0, identity, short);
    }

    fn verify_target(&self, identity: Ieee, short: u16) {
        self.address_reply(1, identity, short);
    }

    fn address_reply(&self, command: u8, identity: Ieee, short: u16) {
        let mut response = vec![0];
        response.extend_from_slice(&identity.0.to_le_bytes());
        response.extend_from_slice(&short.to_le_bytes());
        self.response(
            5,
            command,
            [0],
            Some(Frame::new(0x45, 0x80 | command, response)),
        );
    }

    fn prepare_active(&self) {
        self.identity(COORDINATOR);
        self.response(5, 0x50, network(9), None);
    }

    fn radio(&self) -> Radio<Self> {
        Radio::with_timeout(self.clone(), TIMEOUT)
    }

    fn sent(&self, kind: u8, command: u8) -> Vec<Frame> {
        self.0
            .borrow()
            .tx
            .iter()
            .filter(|frame| frame.is(kind, command))
            .cloned()
            .collect()
    }
}

impl Read for Wire {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        let mut state = self.0.borrow_mut();
        if state.read_error {
            return Err(io::Error::other("disconnected"));
        }
        let count = data.len().min(state.rx.len());
        for (output, input) in data.iter_mut().zip(state.rx.drain(..count)) {
            *output = input;
        }
        Ok(count)
    }
}

impl Write for Wire {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut state = self.0.borrow_mut();
        if state.write_error {
            return Err(io::Error::other("disconnected"));
        }
        state.tx.extend(Decoder::default().feed(data));
        if let Some(responses) = state.responses.pop_front() {
            for frame in responses {
                state.rx.extend(frame.encode().unwrap());
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn session_checks_cancellation_and_never_reuses_stale_replies() {
    let wire = Wire::default();
    let mut session = Session::new(wire.clone(), TIMEOUT);
    wire.feed(Frame::new(0x67, 0, [0]));
    session.poll().unwrap();
    assert!(
        session
            .request(7, 0, &[], &|| true)
            .unwrap_err()
            .contains("timed out")
    );
    assert!(session.next_event(Duration::MAX).is_some());
    assert!(
        session
            .request(7, 0, &[], &|| false)
            .unwrap_err()
            .contains("interrupted")
    );
    wire.0
        .borrow_mut()
        .responses
        .push_back(vec![Frame::new(0x60, 0, [3])]);
    assert!(
        session
            .request(7, 0, &[], &|| true)
            .unwrap_err()
            .contains("rejected")
    );
    wire.feed(Frame::new(0x41, 0x80, []));
    assert!(session.poll().unwrap_err().contains("reset"));
    wire.0.borrow_mut().read_error = true;
    assert!(session.poll().unwrap_err().contains("serial read"));
    wire.0.borrow_mut().write_error = true;
    assert!(
        session
            .request(7, 0, &[], &|| true)
            .unwrap_err()
            .contains("serial write")
    );
}

#[test]
fn session_bounds_backlog_and_drops_expired_events() {
    let wire = Wire::default();
    let mut session = Session::new(wire.clone(), TIMEOUT);
    wire.feed(incoming(4, Command::Toggle));
    session.poll().unwrap();
    assert!(session.next_event(Duration::ZERO).is_none());
    for _ in 0..129 {
        wire.feed(Frame::new(0x44, 0x81, []));
    }
    session.poll().unwrap();
    session.poll().unwrap();
    assert!(session.poll().unwrap_err().contains("overflow"));
}

#[test]
fn restoring_existing_network_checks_identity_and_registers_existing_endpoint() {
    let wire = Wire::default();
    wire.identity(COORDINATOR);
    wire.response(5, 0x50, network(0), None);
    wire.response(1, 0x13, [0x70, 0], None);
    wire.response(1, 8, [0, 1, 0], None);
    wire.response(5, 0x40, [0], Some(Frame::new(0x45, 0xc0, [9])));
    wire.response(5, 0x50, network(9), None);
    wire.response(4, 0, [0xd0], None);
    wire.response(
        5,
        4,
        [0],
        Some(Frame::new(0x45, 0x84, endpoint_descriptor())),
    );
    wire.radio().prepare(config().network, &|| true).unwrap();
    assert_eq!(wire.sent(0x24, 0)[0].data, znp::REGISTER);
    assert_eq!(wire.sent(0x25, 0x40).len(), 1);
}

#[test]
fn refuses_to_use_a_different_or_uncommissioned_network() {
    let wire = Wire::default();
    let cfg = config();
    wire.identity(BUTTON);
    assert!(
        wire.radio()
            .prepare(cfg.network, &|| true)
            .unwrap_err()
            .contains("IEEE")
    );
    wire.identity(COORDINATOR);
    let mut wrong = network(9);
    wrong[23] = 25;
    wire.response(5, 0x50, wrong, None);
    assert!(
        wire.radio()
            .prepare(cfg.network, &|| true)
            .unwrap_err()
            .contains("differs")
    );
    wire.identity(COORDINATOR);
    wire.response(5, 0x50, network(0), None);
    wire.response(1, 0x13, [0, 0], None);
    assert!(
        wire.radio()
            .prepare(cfg.network, &|| true)
            .unwrap_err()
            .contains("no saved network")
    );
    wire.identity(COORDINATOR);
    wire.response(5, 0x50, network(0), None);
    wire.response(1, 0x13, [0x70, 0], None);
    wire.response(1, 8, [0, 1, 2], None);
    assert!(
        wire.radio()
            .prepare(cfg.network, &|| true)
            .unwrap_err()
            .contains("startup option")
    );
    assert!(wire.sent(0x25, 0x40).is_empty());
    assert!(wire.sent(0x24, 0).is_empty());
}

#[test]
fn active_network_and_endpoint_are_checked_on_connect_and_reconnect() {
    let wire = Wire::default();
    let mut radio = wire.radio();
    let cfg = config();
    wire.prepare_active();
    wire.response(4, 0, [0], None);
    radio.prepare(cfg.network, &|| true).unwrap();
    wire.response(5, 0x50, network(0), None);
    assert!(radio.check_active(cfg.network, &|| true).is_err());
    wire.prepare_active();
    wire.response(4, 0, [0xd0], None);
    wire.response(5, 4, [0], Some(Frame::new(0x45, 0x84, [0, 0, 1])));
    assert!(
        radio
            .prepare(cfg.network, &|| true)
            .unwrap_err()
            .contains("no compatible endpoint")
    );
    wire.response(7, 0, [0], None);
    assert!(
        radio
            .identity(&|| true)
            .unwrap_err()
            .contains("invalid coordinator IEEE")
    );
    wire.response(7, 0, [0x84], None);
    assert!(radio.identity(&|| true).unwrap_err().contains("0x84"));
    wire.response(5, 0x50, [], None);
    assert!(
        radio
            .check_active(cfg.network, &|| true)
            .unwrap_err()
            .contains("invalid network")
    );
}

fn press(
    wire: &Wire,
    radio: &mut Radio<Wire>,
    config: &Config,
    recent: &mut RecentPresses,
    frame: Frame,
) -> (Vec<Event>, Result<(), String>) {
    wire.feed(frame);
    radio
        .step(config, recent, &|| true, |_| unreachable!())
        .unwrap();
    let mut events = Vec::new();
    let result = radio.step(config, recent, &|| true, |event| events.push(event));
    (events, result)
}

#[test]
fn receives_routes_and_sends_each_gesture_once_to_its_current_address() {
    let wire = Wire::default();
    let mut radio = wire.radio();
    let mut recent = RecentPresses::default();
    let cfg = config();
    wire.resolve_source(BUTTON);
    wire.resolve_target(IKEA, 0x9988);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 1])));
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        incoming(7, Command::Toggle),
    );
    result.unwrap();
    assert_eq!(
        events,
        [
            Event::Press {
                source: "button1".into(),
                command: Command::Toggle
            },
            Event::Confirmed(Action {
                target: device(IKEA),
                command: Command::Toggle
            }),
        ]
    );
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(7, Command::Toggle),
    );
    assert!(result.is_ok() && events.is_empty());
    wire.resolve_target(SONOFF, 0x6789);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 2])));
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(8, Command::On),
    );
    assert!(result.is_ok());
    assert_eq!(
        events[1],
        Event::Confirmed(Action {
            target: device(SONOFF),
            command: Command::Toggle
        })
    );
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(9, Command::Off),
    );
    assert!(result.is_ok());
    assert_eq!(
        events,
        [Event::Press {
            source: "button1".into(),
            command: Command::Off
        }]
    );
    assert_eq!(
        wire.sent(0x24, 1)
            .iter()
            .map(|frame| frame.data[0])
            .collect::<Vec<_>>(),
        [0x88, 0x89]
    );
}

#[test]
fn one_hold_toggles_all_targets_once_even_if_one_delivery_is_rejected() {
    let mut sample: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    sample["listen_only"] = false.into();
    sample["devices"]["extra_lamp"] = serde_json::json!({
        "ieee": "0011223344556605", "endpoint": 1
    });
    for source in ["button1", "button2"] {
        sample["rules"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "source": source, "command": "off", "send": "toggle",
                "target": ["plug_lamp", "plug_tv_lamp", "extra_lamp"]
            }));
    }
    let cfg = Config::parse(&serde_json::to_vec(&sample).unwrap()).unwrap();
    let targets = [IKEA, SONOFF, Ieee(0x0011223344556605)];
    let expected = targets.map(|ieee| Action {
        target: device(ieee),
        command: Command::Toggle,
    });
    assert_eq!(
        cfg.actions(device(Ieee(BUTTON.0 + 1)), Command::Off),
        expected
    );

    let wire = Wire::default();
    let mut radio = wire.radio();
    let mut recent = RecentPresses::default();
    let addresses = [0x9988, 0x6789, 0x5566];
    for (target, address) in targets.into_iter().zip(addresses) {
        wire.resolve_target(target, address);
    }
    wire.response(4, 1, [0], None);
    wire.response(4, 1, [0], None);
    // The dongle has to receive all three requests before any confirmation arrives.
    wire.0.borrow_mut().responses.push_back(vec![
        Frame::new(0x64, 1, [0]),
        Frame::new(0x44, 0x80, [0, 1, 3]),
        Frame::new(0x44, 0x80, [0, 1, 1]),
        Frame::new(0x44, 0x80, [0xb7, 1, 2]),
    ]);
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(1, Command::Off),
    );
    result.unwrap();
    assert_eq!(events[1], Event::Confirmed(expected[0]));
    assert!(matches!(&events[2], Event::Failed(action, _) if *action == expected[1]));
    assert_eq!(events[3], Event::Confirmed(expected[2]));
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(1, Command::Off),
    );
    assert!(result.is_ok() && events.is_empty());
    let sent = wire.sent(0x24, 1);
    assert_eq!(sent.len(), addresses.len());
    for ((frame, address), transaction) in sent.iter().zip(addresses).zip(1..) {
        assert_eq!(
            frame.data,
            znp::data_request(address, 1, transaction, Command::Toggle)
        );
    }
}

#[test]
fn relay_state_changes_toggle_followers_once_without_echoing_a_button_action() {
    let mut sample: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    sample["listen_only"] = false.into();
    sample["rules"].as_array_mut().unwrap().extend([
        serde_json::json!({"source":"button1", "command":"off", "target":["plug_lamp", "plug_tv_lamp"], "send":"toggle"}),
        serde_json::json!({"source":"plug_lamp", "command":"state_change", "target":"plug_tv_lamp", "send":"toggle"}),
    ]);
    let cfg = Config::parse(&serde_json::to_vec(&sample).unwrap()).unwrap();
    assert_eq!(cfg.state_sources().collect::<Vec<_>>(), [device(IKEA)]);
    let wire = Wire::default();
    let mut radio = wire.radio();
    let mut recent = RecentPresses::default();
    wire.resolve_target(IKEA, 0x9988);
    wire.0.borrow_mut().responses.push_back(vec![
        Frame::new(0x64, 1, [0]),
        on_off_message(IKEA, &[0x18, 0, 0x0a, 0, 0, 0x10, 1]),
        on_off_message(IKEA, &[0x18, 1, 1, 0, 0, 0, 0x10, 0]),
    ]);
    radio.initialize_states(&cfg, &|| true).unwrap();
    radio
        .step(&cfg, &mut recent, &|| true, |event| {
            panic!("stale startup report triggered {event:?}")
        })
        .unwrap();
    assert_eq!(
        wire.sent(0x24, 1)[0].data,
        znp::on_off_read_request(0x9988, 1, 1)
    );

    wire.resolve_target(IKEA, 0x9988);
    wire.resolve_target(SONOFF, 0x6789);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 2])));
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 3])));
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(1, Command::Off),
    );
    assert!(result.is_ok() && events.len() == 3);

    for sequence in [7, 8] {
        let report = on_off_message(IKEA, &[0x18, sequence, 0x0a, 0, 0, 0x10, 1]);
        let (events, result) = press(&wire, &mut radio, &cfg, &mut recent, report);
        assert!(result.is_ok() && events.is_empty());
    }
    wire.resolve_target(SONOFF, 0x6789);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 4])));
    let physical = on_off_message(IKEA, &[0x18, 9, 0x0a, 0, 0, 0x10, 0]);
    let (events, result) = press(&wire, &mut radio, &cfg, &mut recent, physical);
    result.unwrap();
    assert_eq!(
        events,
        [
            Event::StateChanged {
                source: "plug_lamp".into(),
                on: false
            },
            Event::Confirmed(Action {
                target: device(SONOFF),
                command: Command::Toggle
            }),
        ]
    );
    assert_eq!(wire.sent(0x24, 1).len(), 4);
}

#[test]
fn unavailable_starting_state_uses_the_first_valid_report_without_toggling() {
    let mut sample: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
    sample["listen_only"] = false.into();
    sample["rules"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "source":"plug_lamp", "command":"state_change", "target":"plug_tv_lamp", "send":"toggle"
        }));
    let cfg = Config::parse(&serde_json::to_vec(&sample).unwrap()).unwrap();
    let wire = Wire::default();
    let mut radio = wire.radio();
    let mut recent = RecentPresses::default();
    wire.known_target(0xfffe);
    wire.response(5, 0, [0x81], None);
    radio.initialize_states(&cfg, &|| true).unwrap();
    wire.resolve_target(IKEA, 0x9988);
    wire.response(4, 1, [0x84], None);
    radio.initialize_states(&cfg, &|| true).unwrap();

    let mut invalid = on_off_message(IKEA, &[0x18, 7, 0x0a, 0, 0, 0x10, 2]);
    invalid.data[4] = 2;
    invalid.data[5..7].copy_from_slice(&0x9988u16.to_le_bytes());
    let (events, result) = press(&wire, &mut radio, &cfg, &mut recent, invalid.clone());
    assert!(result.is_ok() && events.is_empty());

    let mut first = invalid;
    first.data[33] = 1;
    wire.resolve_source(Ieee(0));
    let (events, result) = press(&wire, &mut radio, &cfg, &mut recent, first.clone());
    assert!(result.is_ok() && events.is_empty());
    wire.resolve_source(IKEA);
    let (events, result) = press(&wire, &mut radio, &cfg, &mut recent, first.clone());
    assert!(result.is_ok() && events.is_empty());
    assert_eq!(wire.sent(0x24, 1).len(), 1);

    first.data[33] = 0;
    wire.resolve_source(IKEA);
    wire.resolve_target(SONOFF, 0x6789);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 2])));
    let (events, result) = press(&wire, &mut radio, &cfg, &mut recent, first);
    result.unwrap();
    assert!(matches!(
        events.as_slice(),
        [Event::StateChanged { on: false, .. }, Event::Confirmed(_)]
    ));
    assert_eq!(wire.sent(0x24, 1).len(), 2);
}

#[test]
fn reaches_a_reparented_device_through_the_dongles_current_address() {
    let wire = Wire::default();
    let mut radio = wire.radio();
    let mut recent = RecentPresses::default();
    let cfg = config();
    wire.resolve_target(IKEA, 0x9988);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 1])));
    press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(1, Command::Toggle),
    )
    .1
    .unwrap();

    wire.known_target(0x7766);
    wire.verify_target(IKEA, 0x7766);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 2])));
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(2, Command::Toggle),
    );
    result.unwrap();
    assert_eq!(
        events[1],
        Event::Confirmed(Action {
            target: device(IKEA),
            command: Command::Toggle
        })
    );
    assert_eq!(wire.sent(0x25, 0).len(), 1);
    assert_eq!(wire.sent(0x25, 1)[1].data, [0x66, 0x77, 0, 0]);
    assert_eq!(
        wire.sent(0x24, 1)[1].data,
        znp::data_request(0x7766, 1, 2, Command::Toggle)
    );
}

#[test]
fn checks_for_a_new_address_when_the_known_address_belongs_to_another_device() {
    let wire = Wire::default();
    let mut radio = wire.radio();
    let mut recent = RecentPresses::default();
    let cfg = config();
    wire.known_target(0x9988);
    wire.verify_target(SONOFF, 0x9988);
    wire.discover_target(IKEA, 0x7766);
    wire.verify_target(IKEA, 0x7766);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0, 1, 1])));
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(1, Command::Toggle),
    );
    result.unwrap();
    assert!(matches!(events[1], Event::Confirmed(_)));
    assert_eq!(
        wire.sent(0x24, 1),
        [Frame::new(
            0x24,
            1,
            znp::data_request(0x7766, 1, 1, Command::Toggle)
        )]
    );

    wire.known_target(0x9988);
    wire.verify_target(SONOFF, 0x9988);
    wire.discover_target(IKEA, 0x9988);
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(2, Command::Toggle),
    );
    result.unwrap();
    assert!(matches!(&events[1], Event::Failed(_, reason) if reason.contains("dropped")));
    assert_eq!(wire.sent(0x24, 1).len(), 1);
}

#[test]
fn listen_only_and_unknown_sources_cannot_send_actions() {
    let wire = Wire::default();
    let mut radio = wire.radio();
    let mut recent = RecentPresses::default();
    let listen = Config::parse(EXAMPLE.as_bytes()).unwrap();
    let (events, result) = press(
        &wire,
        &mut radio,
        &listen,
        &mut recent,
        extended(4, Command::On),
    );
    assert!(result.is_ok() && events.len() == 1);
    wire.resolve_source(Ieee(0));
    let (events, result) = press(
        &wire,
        &mut radio,
        &config(),
        &mut recent,
        incoming(6, Command::On),
    );
    assert!(result.is_ok() && events.is_empty());
    wire.resolve_source(COORDINATOR);
    let (events, result) = press(
        &wire,
        &mut radio,
        &config(),
        &mut recent,
        incoming(7, Command::On),
    );
    assert!(result.is_ok() && events.is_empty());
    radio
        .step(&listen, &mut recent, &|| false, |_| unreachable!())
        .unwrap();
    let (events, result) = press(
        &wire,
        &mut radio,
        &listen,
        &mut recent,
        Frame::new(0x45, 0, []),
    );
    assert!(result.is_ok() && events.is_empty());
    assert!(wire.sent(0x24, 1).is_empty());
}

#[test]
fn failures_report_dropped_commands_without_replaying_toggles() {
    let wire = Wire::default();
    let mut radio = wire.radio();
    let mut recent = RecentPresses::default();
    let cfg = config();
    wire.known_target(0xfffe);
    wire.response(5, 0, [0x81], None);
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(7, Command::Toggle),
    );
    assert!(
        result.is_ok()
            && matches!(&events[1], Event::Failed(_, reason) if reason.contains("resolve"))
    );
    wire.known_target(0xfffe);
    wire.response(5, 0, [0], None);
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(8, Command::Toggle),
    );
    assert!(
        result.is_ok()
            && matches!(&events[1], Event::Failed(_, reason) if reason.contains("dropped"))
    );
    wire.resolve_target(IKEA, 0x9988);
    wire.response(4, 1, [0x84], None);
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(9, Command::Toggle),
    );
    assert!(
        result.is_ok()
            && matches!(&events[1], Event::Failed(_, reason) if reason.contains("rejected"))
    );
    wire.resolve_target(IKEA, 0x9988);
    wire.response(4, 1, [0], Some(Frame::new(0x44, 0x80, [0xb7, 1, 2])));
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(10, Command::Toggle),
    );
    assert!(
        result.is_ok() && matches!(&events[1], Event::Failed(_, reason) if reason.contains("0xb7"))
    );
    wire.resolve_target(IKEA, 0x9988);
    wire.response(4, 1, [0], None);
    let (events, result) = press(
        &wire,
        &mut radio,
        &cfg,
        &mut recent,
        extended(11, Command::Toggle),
    );
    assert!(result.unwrap_err().contains("no retry"));
    assert!(matches!(&events[1], Event::Failed(_, reason) if reason.contains("timed out")));
    let mut reopened = wire.radio();
    let (events, result) = press(
        &wire,
        &mut reopened,
        &cfg,
        &mut recent,
        extended(11, Command::Toggle),
    );
    assert!(result.is_ok() && events.is_empty());
    assert_eq!(wire.sent(0x24, 1).len(), 3);
}

#[test]
fn synchronization_wait_can_be_woken_by_an_exit_request() {
    let control = Control::default();
    let initial = control.snapshot().1;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let start = Instant::now();
            control.wait(initial, Some(Duration::from_secs(1)));
            assert!(start.elapsed() < Duration::from_secs(1));
        });
        control.apply(Input::Exit);
    });
}

#[test]
fn remote_owner_reads_and_writes_serial_without_using_the_rule_parser() {
    let wire = Wire::default();
    let mut radio = Radio::new(wire.clone());
    let command = Frame::new(0x25, 4, [1, 0, 1, 0, 242]);
    let reply = Frame::new(0x65, 4, [0]);
    wire.response(5, 4, [0], None);
    radio
        .serial()
        .write_all(&command.encode().unwrap())
        .unwrap();
    let mut bytes = [0; 6];
    radio.serial().read_exact(&mut bytes).unwrap();
    assert_eq!(bytes.to_vec(), reply.encode().unwrap());
    assert_eq!(wire.sent(0x25, 4), [command]);
}

#[test]
fn a_ready_network_can_be_reverified_after_remote_use() {
    let wire = Wire::default();
    let mut radio = wire.radio();
    wire.response(5, 0x50, network(9), None);
    radio.check_active(config().network, &|| true).unwrap();
}
