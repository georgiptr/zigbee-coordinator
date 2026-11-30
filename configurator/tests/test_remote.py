import contextlib
import hashlib
import hmac
import json
import os
import socket
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

from zigbee_tools.cli import main
from zigbee_tools.protocol import Decoder, Frame, ProtocolError
from zigbee_tools.remote import HELLO, MAX_MESSAGE, RemoteTransport, load_settings
from zigbee_tools.simulator import development_catalog

KEY = bytes(range(32))
NONCE = bytes(reversed(range(32)))


class Peer:
    def __init__(self, socket):
        self.socket = socket
        self.socket.settimeout(2)
        self.sent = 0
        self.received = 0

    def exact(self, count):
        value = b""
        while len(value) < count:
            chunk = self.socket.recv(count - len(value))
            if not chunk:
                raise EOFError
            value += chunk
        return value

    def tag(self, kind, value):
        return hmac.new(KEY, kind + NONCE + value, hashlib.sha256).digest()

    def hello(self, *, marker=HELLO, ready=b"\0ready"):
        self.socket.sendall(marker + NONCE)
        if marker != HELLO:
            return
        assert self.exact(32) == self.tag(b"auth", b"")
        self.send(ready)

    def send(self, data, *, valid=True):
        packet = len(data).to_bytes(4, "big") + data
        proof = self.tag(b"server", self.sent.to_bytes(8, "big") + packet)
        self.sent += 1
        self.socket.sendall(packet + (proof if valid else bytes(32)))

    def request(self):
        header = self.exact(4)
        payload = self.exact(int.from_bytes(header, "big"))
        proof = self.tag(b"client", self.received.to_bytes(8, "big") + header + payload)
        self.received += 1
        assert self.exact(32) == proof
        return payload


@contextlib.contextmanager
def connected(handle):
    left, right = socket.socketpair()
    errors = []

    def serve():
        with right:
            try:
                handle(Peer(right))
            except Exception as error:
                errors.append(error)

    thread = threading.Thread(target=serve)
    thread.start()
    try:
        with left, patch("zigbee_tools.remote.socket.create_connection", return_value=left):
            # AF_UNIX socket pairs have no TCP_NODELAY. Exercise protocol I/O unchanged.
            with patch.object(socket.socket, "setsockopt", autospec=True):
                yield lambda: RemoteTransport("host.test", KEY)
    finally:
        thread.join(timeout=3)
        if errors:
            raise errors[0]
        if thread.is_alive():
            raise AssertionError("remote test peer did not finish")


class RemoteTests(unittest.TestCase):
    def test_unreachable_server_reports_the_fixed_endpoint(self):
        with patch("zigbee_tools.remote.socket.create_connection", side_effect=TimeoutError):
            with self.assertRaisesRegex(ProtocolError, "host.test:48263"):
                RemoteTransport("host.test", KEY)

    def test_settings_are_portable_and_secret_must_be_exactly_32_bytes(self):
        with tempfile.TemporaryDirectory(dir=os.getcwd()) as folder:
            root = Path(folder)
            config = root / "remote.json"
            secret = root / "remote.key"
            with self.assertRaisesRegex(ProtocolError, "remote.json"):
                load_settings(root)
            config.write_text('{"host": "  zigbee-host  "}', encoding="utf-8")
            secret.write_text(KEY.hex(), encoding="ascii")
            self.assertEqual(load_settings(root), ("zigbee-host", KEY))
            for invalid in ("", "x" * 64, "00 " * 21 + "0"):
                secret.write_text(invalid, encoding="ascii")
                with self.assertRaisesRegex(ProtocolError, "remote.key"):
                    load_settings(root)
            config.write_text('{"host": 123}', encoding="utf-8")
            with self.assertRaisesRegex(ProtocolError, "hostname"):
                load_settings(root)

    def test_signed_roundtrip_forwards_frames_and_heartbeats(self):
        command = Frame(0x25, 0x50)
        reply = Frame(0x65, 0x50, b"test").encode()

        def serve(peer):
            peer.hello()
            self.assertEqual(peer.request(), b"\x01" + command.encode())
            peer.send(b"\x01" + reply)
            self.assertEqual(peer.request(), b"\0")
            peer.send(b"\x01" + reply)

        with connected(serve) as open_transport:
            transport = open_transport()
            self.assertEqual(transport.write(command.encode()), len(command.encode()))
            self.assertEqual(transport.read(2), reply[:2])
            self.assertEqual(transport.read(256), reply[2:])
            transport.last_write -= 6
            self.assertEqual(transport.read(256), reply)
            with self.assertRaisesRegex(ProtocolError, "disconnected"):
                transport.read(256)
            transport.close()

    def test_invalid_handshake_or_response_ends_session(self):
        for marker, ready, reason in (
            (b"bad!", b"\0ready", "version"),
            (b"BUSY", b"\0ready", "already connected"),
            (HELLO, b"\0no", "did not accept"),
        ):
            with connected(lambda peer: peer.hello(marker=marker, ready=ready)) as open_transport:
                with self.assertRaisesRegex(ProtocolError, reason):
                    open_transport()
        for payload, valid, reason in (
            (b"\x01bad", False, "authentication"),
            (b"\x02command rejected", True, "command rejected"),
            (b"\x03wrong", True, "unexpected"),
        ):

            def serve(peer):
                peer.hello()
                peer.request()
                peer.send(payload, valid=valid)

            with connected(serve) as open_transport:
                transport = open_transport()
                transport.send_message(b"\0")
                with self.assertRaisesRegex(ProtocolError, reason):
                    transport.read(256)
                transport.close()
        for size in (0, MAX_MESSAGE + 1):
            with self.assertRaisesRegex(ProtocolError, "message length"):
                RemoteTransport.size(size.to_bytes(4, "big"))

    def test_partial_record_and_idle_timeout_do_not_drop_bytes(self):
        ready = threading.Event()
        sent = threading.Event()

        def serve(peer):
            peer.hello()
            peer.socket.sendall(b"\x00\x00")
            ready.set()
            sent.wait(timeout=2)
            payload = b"\x01" + Frame(0x65, 0x50).encode()
            packet = len(payload).to_bytes(4, "big") + payload
            proof = peer.tag(b"server", peer.sent.to_bytes(8, "big") + packet)
            peer.socket.sendall(packet[2:] + proof)

        with connected(serve) as open_transport:
            transport = open_transport()
            self.assertTrue(ready.wait(timeout=2))
            self.assertEqual(transport.read(256), b"")
            self.assertEqual(transport.read(256), b"")
            sent.set()
            (frame,) = Decoder().feed(transport.read(256))
            self.assertEqual(frame, Frame(0x65, 0x50))
            transport.close()

    def test_cli_remote_detect_checks_the_saved_network(self):
        catalog = development_catalog()
        with tempfile.TemporaryDirectory(dir=os.getcwd()) as folder:
            root = Path(folder)
            (root / "devices.json").write_text(json.dumps(catalog), encoding="utf-8")
            (root / "pyproject.toml").write_text('[project]\nversion = "1.0.0"\n', encoding="utf-8")
            with (
                patch("zigbee_tools.cli.ROOT", root),
                patch("zigbee_tools.io.load_settings", return_value=("remote", KEY)),
                patch("zigbee_tools.io.RemoteTransport") as transport,
            ):
                from zigbee_tools.simulator import Simulator

                simulated = Simulator(catalog)
                simulated.active = True
                transport.return_value = simulated
                with patch("zigbee_tools.cli.emit") as emit:
                    self.assertEqual(main(["--remote", "detect"]), 0)
                self.assertEqual(emit.call_args.args[1]["status"], "connected")
                self.assertEqual(transport.call_args.args, ("remote", KEY))
