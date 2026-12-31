use super::{Status, remote, serial};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zigbee_coordinator::{
    config::{Command, Config},
    control::{Control, Mode},
    radio::{Event, Radio, RecentPresses},
};

const RETRY: Duration = Duration::from_secs(5);
const HEALTH_CHECK: Duration = Duration::from_secs(15);
const MAX_LOG: u64 = 512 * 1024;
const MAX_CONFIG: u64 = 128 * 1024;

pub fn append(log: &Path, message: &str) -> io::Result<()> {
    if log
        .metadata()
        .is_ok_and(|metadata| metadata.len() >= MAX_LOG)
    {
        let older = log.with_extension("log.1");
        match fs::remove_file(&older) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(log, older)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(log)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    writeln!(file, "{timestamp} {message}")
}

pub fn load_config(path: &Path) -> Result<Config, String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_CONFIG + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Config::parse(&bytes).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn run(
    control: Arc<Control>,
    config: Arc<Config>,
    log: PathBuf,
    development: bool,
    listener: Arc<remote::Listener>,
    mut show: impl FnMut(Status),
) {
    let mut last = None;
    let mut publish = |status: Status| {
        if last.as_ref() != Some(&status) {
            let _ = append(&log, status.label());
            show(status.clone());
            last = Some(status);
        }
    };
    let mut recent = RecentPresses::default();
    let mut last_attempt_was_idle = true;
    loop {
        let (mode, generation) = control.snapshot();
        let running = || control.permits(generation);
        match mode {
            Mode::Exit => break,
            Mode::Paused => publish(Status::Paused),
            Mode::Sleeping => publish(Status::Sleeping),
            Mode::Active if development => publish(Status::Development),
            Mode::Active => {
                if last_attempt_was_idle {
                    publish(Status::Connecting);
                }
                let result = serve(
                    &config,
                    &mut recent,
                    &log,
                    &running,
                    &mut publish,
                    &listener,
                );
                if running() {
                    match result {
                        Ok(()) => {
                            last_attempt_was_idle = true;
                            continue;
                        }
                        Err(ConnectError::Waiting(error)) => publish(Status::Waiting(error)),
                        Err(ConnectError::Fault(error)) => publish(Status::Failed(error)),
                    }
                    control.wait(generation, Some(RETRY));
                }
                last_attempt_was_idle = !running();
                continue;
            }
        }
        last_attempt_was_idle = true;
        control.wait(generation, None);
    }
}

enum ConnectError {
    Waiting(String),
    Fault(String),
}

fn connect(
    config: &Config,
    running: &impl Fn() -> bool,
) -> Result<(String, Radio<serial::Serial>), ConnectError> {
    let ports = serial::candidates(config.usb)
        .map_err(|error| ConnectError::Fault(format!("USB discovery failed: {error}")))?;
    let mut confirmed = None;
    let mut issue = None;
    for port in ports {
        if !running() {
            break;
        }
        match serial::Serial::open(&port) {
            Ok(wire) => {
                let mut radio = Radio::new(wire);
                match radio.identity(running) {
                    Ok(ieee) if ieee == config.network.coordinator_ieee => {
                        if confirmed.is_some() {
                            return Err(ConnectError::Fault(
                                "multiple USB ports report the saved IEEE".into(),
                            ));
                        }
                        confirmed = Some((port, radio));
                    }
                    Ok(_) => issue = Some(format!("{port} has a different Zigbee IEEE address")),
                    Err(error) => issue = Some(format!("{port} identity unverified: {error}")),
                }
            }
            Err(error) => issue = Some(format!("{port} unavailable: {error}")),
        }
    }
    confirmed.ok_or_else(|| {
        ConnectError::Waiting(
            issue.unwrap_or_else(|| "waiting for the commissioned USB dongle".into()),
        )
    })
}

fn serve(
    config: &Config,
    recent: &mut RecentPresses,
    log: &Path,
    running: &impl Fn() -> bool,
    publish: &mut impl FnMut(Status),
    listener: &remote::Listener,
) -> Result<(), ConnectError> {
    let (port, mut radio) = connect(config, running)?;
    let ready = if config.listen_only {
        Status::Listening(port)
    } else {
        Status::Active(port)
    };
    let automate = || running() && !listener.enabled();
    if automate() {
        if let Err(error) = radio
            .prepare(config.network, &automate)
            .and_then(|()| radio.initialize_states(config, &automate))
        {
            return if automate() {
                Err(ConnectError::Fault(error))
            } else {
                Ok(())
            };
        }
        if !listener.enabled() {
            publish(ready.clone());
        }
    }
    let mut health = Instant::now();
    while running() {
        if listener.enabled() {
            publish(Status::RemoteMaintenance);
            while running() && listener.enabled() {
                let connection = listener
                    .service_socket(false, log)
                    .map_err(|error| ConnectError::Fault(format!("remote accept: {error}")))?;
                if let Some((generation, client)) = connection {
                    radio.serial().purge().map_err(|error| {
                        ConnectError::Fault(format!("prepare remote serial stream: {error}"))
                    })?;
                    if let Err(error) =
                        remote::relay(radio.serial(), listener, generation, client, running, log)
                    {
                        let _ = append(log, &format!("Remote serial session ended: {error}"));
                        return Err(ConnectError::Fault(error.to_string()));
                    }
                    continue;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            // Reset the serial stream and protocol parser before resuming rules.
            return Ok(());
        }
        if health.elapsed() >= HEALTH_CHECK {
            if let Err(error) = radio.check_active(config.network, &automate) {
                return if automate() {
                    Err(ConnectError::Fault(error))
                } else {
                    Ok(())
                };
            }
            health = Instant::now();
        }
        let mut log_error = None;
        let mut action_failed = false;
        let result = radio.step(config, recent, &automate, |event| {
            let message = match event {
                Event::Press { source, command } => {
                    format!("Received {command:?} from {source}")
                }
                Event::StateChanged { source, on } => {
                    let state = if on { "on" } else { "off" };
                    format!("{source} reported a change to {state}")
                }
                Event::Confirmed(action) => {
                    if !action_failed {
                        publish(ready.clone());
                    }
                    format!(
                        "Zigbee delivery confirmed: {:?} to {} ({} endpoint {})",
                        action.command,
                        config.name(action.target).unwrap_or("device"),
                        action.target.ieee,
                        action.target.endpoint
                    )
                }
                Event::Failed(action, reason) => {
                    action_failed = true;
                    publish(Status::Failed(reason.clone()));
                    format!(
                        "Action {:?} to {} ({} endpoint {}): {reason}",
                        action.command,
                        config.name(action.target).unwrap_or("device"),
                        action.target.ieee,
                        action.target.endpoint
                    )
                }
            };
            if let Err(error) = append(log, &message) {
                log_error = Some(error);
            }
        });
        if let Err(error) = result {
            return if automate() {
                Err(ConnectError::Fault(error))
            } else {
                Ok(())
            };
        }
        if let Some(error) = log_error {
            publish(Status::Failed(format!("log write failed: {error}")));
        }
    }
    Ok(())
}

pub fn simulate(config: &Config, log: &Path, command: Command) -> io::Result<()> {
    use zigbee_coordinator::config::{Device, Ieee};
    let source = Device {
        ieee: Ieee(0x0011223344556601),
        endpoint: 1,
    };
    let actions = config.actions(source, command);
    let output = if actions.is_empty() {
        "no outgoing action".into()
    } else {
        actions
            .iter()
            .map(|action| {
                format!(
                    "would send {:?} to {} endpoint {}",
                    action.command, action.target.ieee, action.target.endpoint
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    append(
        log,
        &format!("Development: simulated {command:?} from button1; {output}"),
    )
}
