"""Authenticated Configurator transport over a fixed TCP port."""

import hashlib
import hmac
import socket
import time
from pathlib import Path

from .protocol import ProtocolError
from .state import read_json

PORT = 48263
MAX_MESSAGE = 16 * 1024
HELLO = b"ZBC2"


def load_settings(root):
    try:
        data = read_json(Path(root) / "remote.json")
        host = data["host"]
        if not isinstance(host, str) or not host.strip():
            raise ValueError("host must be a nonempty IP address or hostname")
        with (Path(root) / "remote.key").open("rb") as stream:
            raw = stream.read(129).strip()
        if len(raw) != 64:
            raise ValueError("remote.key must contain 64 hex digits")
        key = bytes.fromhex(raw.decode("ascii"))
        if len(key) != 32:
            raise ValueError("remote.key must contain 64 hex digits")
        return host.strip(), key
    except (OSError, TypeError, ValueError, KeyError) as error:
        raise ProtocolError(f"invalid remote.json or remote.key: {error}") from error


class RemoteTransport:
    def __init__(self, host, key):
        try:
            self.socket = socket.create_connection((host, PORT), timeout=4)
        except OSError as error:
            raise ProtocolError(
                f"could not connect to Coordinator at {host}:{PORT}: {error}"
            ) from error
        self.key = key
        self.rx = 0
        self.tx = 0
        self.pending = bytearray()
        self.frames = bytearray()
        self.last_write = time.monotonic()
        try:
            self.socket.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            marker = self.receive_exactly(4)
            if marker == b"BUSY":
                raise ProtocolError("another Configurator session is already connected")
            if marker != HELLO:
                raise ProtocolError("incompatible Coordinator protocol version; update both apps")
            self.nonce = self.receive_exactly(32)
            self.socket.sendall(self.tag(b"auth", b""))
            if self.receive_message() != b"\0ready":
                raise ProtocolError("Coordinator did not accept the remote session")
            self.socket.settimeout(0.08)
        except BaseException:
            self.close()
            raise

    def close(self):
        self.socket.close()

    def tag(self, label, data):
        return hmac.new(self.key, label + self.nonce + data, hashlib.sha256).digest()

    def receive_exactly(self, size):
        data = bytearray()
        while len(data) < size:
            chunk = self.socket.recv(size - len(data))
            if not chunk:
                raise ProtocolError("Coordinator closed the remote session")
            data.extend(chunk)
        return bytes(data)

    def receive_message(self):
        header = self.receive_exactly(4)
        size = self.size(header)
        return self.verify(header + self.receive_exactly(size + 32))

    @staticmethod
    def size(header):
        size = int.from_bytes(header, "big")
        if not 0 < size <= MAX_MESSAGE:
            raise ProtocolError("invalid Coordinator message length")
        return size

    def verify(self, packet):
        expected = self.tag(b"server", self.rx.to_bytes(8, "big") + packet[:-32])
        if not hmac.compare_digest(expected, packet[-32:]):
            raise ProtocolError("Coordinator message authentication failed")
        self.rx += 1
        return packet[4:-32]

    def send_message(self, payload):
        packet = len(payload).to_bytes(4, "big") + payload
        tag = self.tag(b"client", self.tx.to_bytes(8, "big") + packet)
        self.socket.sendall(packet + tag)
        self.tx += 1
        self.last_write = time.monotonic()

    def write(self, packet):
        if not packet or len(packet) >= MAX_MESSAGE:
            raise ProtocolError("invalid remote serial write size")
        self.send_message(b"\x01" + packet)
        return len(packet)

    def read(self, count):
        if time.monotonic() - self.last_write >= 5:
            self.send_message(b"\0")
        if not self.frames:
            try:
                data = self.socket.recv(4096)
            except TimeoutError:
                return b""
            if not data:
                raise ProtocolError("Coordinator disconnected; inspect before retrying")
            self.pending.extend(data)
            while len(self.pending) >= 4:
                length = 4 + self.size(self.pending[:4]) + 32
                if len(self.pending) < length:
                    break
                message = self.verify(self.pending[:length])
                del self.pending[:length]
                if message[0] == 2:
                    raise ProtocolError(message[1:].decode("utf-8", "replace"))
                if message[0] != 1:
                    raise ProtocolError("unexpected Coordinator response")
                self.frames.extend(message[1:])
        result = bytes(self.frames[:count])
        del self.frames[:count]
        return result
