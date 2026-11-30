use super::worker;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    ptr::null_mut,
    sync::Mutex,
    time::{Duration, Instant},
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_HMAC_SHA256_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, BCryptHash,
};
use zigbee_coordinator::remote_protocol::{MAX_MESSAGE, PORT};

const HELLO: &[u8] = b"ZBC2";
const AUTH_TIMEOUT: Duration = Duration::from_secs(4);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Server {
    listener: TcpListener,
    key: [u8; 32],
}

impl Server {
    pub fn read_key(root: &Path) -> io::Result<[u8; 32]> {
        let path = root.join("remote.key");
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(129)
            .read_to_end(&mut bytes)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(io::Error::other)?
            .trim();
        if text.len() != 64 || !text.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return Err(io::Error::other("remote.key must contain 64 hex digits"));
        }
        let mut key = [0; 32];
        for (index, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
                .map_err(io::Error::other)?;
        }
        Ok(key)
    }

    pub fn open(address: Ipv4Addr, key: [u8; 32]) -> io::Result<Self> {
        let listener = TcpListener::bind((address, PORT))?;
        listener.set_nonblocking(true)?;
        Ok(Self { listener, key })
    }

    pub fn accept(&self, log: &Path) -> io::Result<Option<Client>> {
        let (socket, _) = match self.listener.accept() {
            Ok(client) => client,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(error),
        };
        match Client::new(socket, self.key) {
            Ok(client) => Ok(Some(client)),
            Err(error) => {
                worker::append(log, &format!("Remote handshake setup: {error}"))?;
                Ok(None)
            }
        }
    }

    pub fn reject_extra(&self) {
        if let Ok((mut socket, _)) = self.listener.accept() {
            let _ = socket.set_nonblocking(true);
            let _ = socket.write_all(b"BUSY");
        }
    }
}

#[derive(Default)]
pub struct Listener {
    state: Mutex<ListenerState>,
}

#[derive(Default)]
struct ListenerState {
    server: Option<Server>,
    generation: u64,
}

impl Listener {
    pub fn enabled(&self) -> bool {
        self.state.lock().expect("listener lock").server.is_some()
    }

    pub fn set(&self, server: Option<Server>) {
        let mut state = self.state.lock().expect("listener lock");
        state.generation += 1;
        state.server = server;
    }

    fn permits(&self, generation: u64) -> bool {
        let state = self.state.lock().expect("listener lock");
        state.server.is_some() && state.generation == generation
    }

    pub fn service_socket(&self, busy: bool, log: &Path) -> io::Result<Option<(u64, Client)>> {
        let state = self.state.lock().expect("listener lock");
        let Some(server) = &state.server else {
            return Ok(None);
        };
        if busy {
            server.reject_extra();
            return Ok(None);
        }
        Ok(server.accept(log)?.map(|client| (state.generation, client)))
    }
}

pub struct Client {
    socket: TcpStream,
    key: [u8; 32],
    nonce: [u8; 32],
    pending: Vec<u8>,
    last_input: Instant,
    packet_started: Option<Instant>,
    counters: Option<(u64, u64)>,
}

fn tag(key: &[u8; 32], data: &[u8]) -> io::Result<[u8; 32]> {
    let mut hash = [0; 32];
    // SAFETY: all buffers match the lengths passed to the Windows HMAC primitive.
    let result = unsafe {
        BCryptHash(
            BCRYPT_HMAC_SHA256_ALG_HANDLE,
            key.as_ptr(),
            32,
            data.as_ptr(),
            data.len() as u32,
            hash.as_mut_ptr(),
            32,
        )
    };
    if result != 0 {
        return Err(io::Error::other(format!(
            "Windows HMAC failed ({result:#x})"
        )));
    }
    Ok(hash)
}

fn same_tag(left: &[u8], right: &[u8; 32]) -> bool {
    left.iter()
        .zip(right)
        .fold(0, |difference, (a, b)| difference | (a ^ b))
        == 0
}

impl Client {
    fn new(mut socket: TcpStream, key: [u8; 32]) -> io::Result<Self> {
        socket.set_nodelay(true)?;
        socket.set_nonblocking(true)?;
        let mut nonce = [0; 32];
        // SAFETY: this initialized buffer is writable for all 32 requested bytes.
        let status = unsafe {
            BCryptGenRandom(
                null_mut(),
                nonce.as_mut_ptr(),
                32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(io::Error::other(format!(
                "Windows RNG failed ({status:#x})"
            )));
        }
        let hello = [HELLO, nonce.as_slice()].concat();
        socket.write_all(&hello)?;
        Ok(Self {
            socket,
            key,
            nonce,
            pending: Vec::new(),
            last_input: Instant::now(),
            packet_started: None,
            counters: None,
        })
    }

    pub fn authenticated(&self) -> bool {
        self.counters.is_some()
    }

    pub fn poll(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut bytes = [0; 4096];
        match self.socket.read(&mut bytes) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => {
                if self.pending.is_empty() {
                    self.packet_started = Some(Instant::now());
                }
                self.pending.extend_from_slice(&bytes[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
        let timeout = if self.authenticated() {
            IDLE_TIMEOUT
        } else {
            AUTH_TIMEOUT
        };
        if self.last_input.elapsed() >= timeout
            || self
                .packet_started
                .is_some_and(|start| start.elapsed() >= AUTH_TIMEOUT)
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if !self.authenticated() {
            let Some(input) = self.pending.get(..32) else {
                return Ok(None);
            };
            let proof = tag(&self.key, &[b"auth".as_slice(), &self.nonce].concat())?;
            if !same_tag(input, &proof) {
                return Err(io::Error::other("remote authentication failed"));
            }
            self.pending.drain(..32);
            if self.pending.is_empty() {
                self.packet_started = None;
            }
            self.counters = Some((0, 0));
            self.last_input = Instant::now();
            self.send(0, b"ready")?;
        }
        let Some(header) = self.pending.first_chunk::<4>() else {
            return Ok(None);
        };
        let size = u32::from_be_bytes(*header) as usize;
        if size > MAX_MESSAGE || size == 0 {
            return Err(io::Error::other("invalid remote request size"));
        }
        let Some(packet) = self.pending.get(..4 + size + 32) else {
            return Ok(None);
        };
        let (rx, _) = self.counters.expect("authenticated above");
        let proof = tag(
            &self.key,
            &[
                b"client".as_slice(),
                &self.nonce,
                &rx.to_be_bytes(),
                &packet[..4 + size],
            ]
            .concat(),
        )?;
        if !same_tag(&packet[4 + size..], &proof) {
            return Err(io::Error::other("remote request authentication failed"));
        }
        self.counters.as_mut().expect("authenticated above").0 += 1;
        let bytes = match &packet[4..4 + size] {
            [0] => None,
            [1, data @ ..] if !data.is_empty() => Some(data.to_vec()),
            _ => return Err(io::Error::other("invalid remote transport message")),
        };
        self.pending.drain(..4 + size + 32);
        self.last_input = Instant::now();
        if self.pending.is_empty() {
            self.packet_started = None;
        }
        Ok(bytes)
    }

    pub fn send(&mut self, kind: u8, data: &[u8]) -> io::Result<()> {
        if !self.authenticated() {
            return Ok(());
        }
        let tx = self.counters.expect("authenticated above").1;
        let mut packet = ((data.len() + 1) as u32).to_be_bytes().to_vec();
        packet.push(kind);
        packet.extend_from_slice(data);
        let proof = tag(
            &self.key,
            &[
                b"server".as_slice(),
                &self.nonce,
                &tx.to_be_bytes(),
                &packet,
            ]
            .concat(),
        )?;
        packet.extend(proof);
        // A slow client loses its session instead of blocking the radio worker.
        self.socket.write_all(&packet)?;
        self.counters.as_mut().expect("authenticated above").1 += 1;
        Ok(())
    }
}

/// Owns the serial stream for the entire remote session. Both directions carry
/// opaque byte chunks, including any unsolicited radio traffic.
pub fn relay(
    wire: &mut (impl Read + Write),
    listener: &Listener,
    generation: u64,
    mut client: Client,
    running: &impl Fn() -> bool,
    log: &Path,
) -> io::Result<()> {
    let mut buffer = [0; 256];
    while running() && listener.permits(generation) {
        listener.service_socket(true, log)?;
        match client.poll() {
            Ok(Some(bytes)) if running() && listener.permits(generation) => {
                wire.write_all(&bytes)?;
            }
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
        if client.authenticated() {
            let count = wire.read(&mut buffer)?;
            if count != 0 {
                client.send(1, &buffer[..count])?;
            }
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::Ipv4Addr, thread};

    fn connect(listener: &TcpListener, key: [u8; 32]) -> (TcpStream, Client) {
        let socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let server = Client::new(listener.accept().unwrap().0, key).unwrap();
        (socket, server)
    }

    #[test]
    fn listener_defaults_off_and_disabling_releases_port_and_invalidates_session() {
        let control = Listener::default();
        assert!(!control.enabled());
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = socket.local_addr().unwrap();
        socket.set_nonblocking(true).unwrap();
        control.set(Some(Server {
            listener: socket,
            key: [7; 32],
        }));
        assert!(control.enabled());
        let peer = TcpStream::connect(endpoint).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let (generation, client) = loop {
            if let Some(session) = control
                .service_socket(false, Path::new("unused.log"))
                .unwrap()
            {
                break session;
            }
            assert!(
                Instant::now() < deadline,
                "listener did not accept the peer"
            );
            thread::sleep(Duration::from_millis(1));
        };
        assert!(control.permits(generation));
        control.set(None);
        assert!(!control.enabled());
        assert!(!control.permits(generation));
        assert!(TcpStream::connect(endpoint).is_err());
        drop((peer, client));
    }

    #[test]
    fn windows_hmac_matches_python_and_tcp_authentication_gates_requests() {
        let key = [0x42; 32];
        assert_eq!(
            tag(&key, b"zigbee").unwrap(),
            [
                34, 94, 150, 27, 160, 62, 122, 73, 233, 81, 73, 181, 213, 109, 227, 27, 119, 162,
                119, 93, 226, 249, 32, 172, 128, 145, 161, 105, 149, 187, 211, 249
            ]
        );
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let (mut socket, mut server) = connect(&listener, key);
        let mut hello = [0; 36];
        socket.read_exact(&mut hello).unwrap();
        assert_eq!(&hello[..4], HELLO);
        let nonce = &hello[4..];
        let proof = tag(&key, &[b"auth".as_slice(), nonce].concat()).unwrap();
        socket.write_all(&proof).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while !server.authenticated() && Instant::now() < deadline {
            assert!(server.poll().unwrap().is_none());
            thread::yield_now();
        }
        assert!(server.authenticated());
        let mut ready = [0; 42];
        socket.read_exact(&mut ready).unwrap();
        assert_eq!(&ready[4..10], b"\0ready");
        assert_eq!(
            &ready[10..],
            &tag(
                &key,
                &[b"server".as_slice(), nonce, &[0; 8], &ready[..10]].concat()
            )
            .unwrap()
        );
        let payload = [1, 0xfe, 0, 0x25, 0x50, 0x75];
        let mut message = (payload.len() as u32).to_be_bytes().to_vec();
        message.extend(payload);
        let proof = tag(
            &key,
            &[b"client".as_slice(), nonce, &[0; 8], &message].concat(),
        )
        .unwrap();
        message.extend(proof);
        socket.write_all(&message).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let request = loop {
            if let Some(request) = server.poll().unwrap() {
                break request;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        assert_eq!(request, payload[1..]);
        socket.write_all(&message).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Err(error) = server.poll() {
                assert!(error.to_string().contains("authentication failed"));
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }

        let (mut impostor, mut unauthenticated) = connect(&listener, key);
        impostor.write_all(&[0; 32]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Err(error) = unauthenticated.poll() {
                assert!(error.to_string().contains("authentication failed"));
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
    }
}
