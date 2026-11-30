"""Thin serial/file adapters. Resource owners release handles on every exit."""

import json
import os
import time
from contextlib import ExitStack
from pathlib import Path

from .coordinator import Coordinator
from .detection import detect
from .protocol import ProtocolError, Session
from .remote import RemoteTransport, load_settings
from .simulator import Simulator, development_catalog
from .state import Catalog, Registry, read_json, write_json


class InstanceLock:
    def __init__(self, path):
        self.path = Path(path)
        self.file = None

    def __enter__(self):
        self.file = self.path.open("a+b")
        self.file.seek(0, 2)
        if not self.file.tell():
            self.file.write(b"0")
            self.file.flush()
        self.file.seek(0)
        try:
            if os.name == "nt":
                import msvcrt

                msvcrt.locking(self.file.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(self.file.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as error:
            self.file.close()
            raise ProtocolError("another session owns this data folder") from error
        return self

    def __exit__(self, *_):
        self.file.close()


class SerialTransport:
    def __init__(self, port):
        import serial

        self.serial = serial.Serial(port=None, baudrate=115200, timeout=0.08, write_timeout=1)
        self.serial.dtr = False
        self.serial.rts = False
        self.serial.port = port
        try:
            self.serial.open()
        except BaseException:
            self.serial.close()
            raise

    def read(self, count):
        return self.serial.read(count)

    def write(self, packet):
        return self.serial.write(packet)

    def close(self):
        self.serial.close()


def ports():
    from serial.tools.list_ports import comports

    return [
        {
            "port": p.device,
            "description": p.description,
            "vid": p.vid,
            "pid": p.pid,
            "serial_number": p.serial_number,
        }
        for p in comports()
    ]


def detect_dongle(root, *, live=False, data_dir=None):
    root = Path(root)
    catalog = Catalog(read_json(root / "devices.json") if live else development_catalog())
    available = ports() if live else [{"port": "SIMULATED", **catalog.data["coordinator_usb"]}]

    def identify(port):
        with ExitStack() as stack:
            if live:
                directory = Path(data_dir) if data_dir else root
                directory.mkdir(parents=True, exist_ok=True)
                stack.enter_context(InstanceLock(directory / ".zigbee.lock"))
                transport = SerialTransport(port)
            else:
                transport = Simulator(catalog.data)
            stack.callback(transport.close)
            # No event observer or registry writes: this may be a different radio.
            return Coordinator(Session(transport), catalog).identity()

    return {
        "mode": "LIVE" if live else "DEVELOPMENT — synthetic devices",
        **detect(catalog.data, available, identify),
    }


class Runtime:
    def __init__(
        self, root, *, live=False, apply=False, port=None, remote=False, data_dir=None, emit=None
    ):
        self.root = Path(root)
        self.live = live or remote
        self.remote = remote
        self.port = port
        self.apply = apply
        base = Path(data_dir) if data_dir else self.root
        self.directory = base if self.live else base / ".development"
        self.emit = emit or (lambda *_: None)
        self.stack = ExitStack()

    def __enter__(self):
        try:
            self.directory.mkdir(parents=True, exist_ok=True)
            self.stack.enter_context(InstanceLock(self.directory / ".zigbee.lock"))
            self.catalog = Catalog(
                read_json(self.root / "devices.json") if self.live else development_catalog()
            )
            self.registry_path = self.directory / "homeautomation-registry.json"
            self.registry = Registry(
                read_json(self.registry_path) if self.registry_path.exists() else None
            )
            if self.remote:
                self.transport = RemoteTransport(*load_settings(self.root))
            elif self.live and not self.port:
                raise ProtocolError("live access requires an explicit --port")
            else:
                self.transport = (
                    SerialTransport(self.port) if self.live else Simulator(self.catalog.data)
                )
            self.stack.callback(self.transport.close)
            name = f"homeautomation-capture-{time.time_ns()}-{os.getpid()}.jsonl"
            self.capture = self.stack.enter_context(
                (self.directory / name).open("x", encoding="utf-8")
            )
            self.session = Session(self.transport, trace=self.trace, observer=self.observe)
            self.radio = Coordinator(
                self.session, self.catalog, allow_writes=not self.live or self.apply
            )
            return self
        except BaseException:
            self.stack.close()
            raise

    def trace(self, direction, frame):
        self.capture.write(
            json.dumps(
                {
                    "unix_ms": int(time.time() * 1000),
                    "direction": direction,
                    "cmd0": frame.cmd0,
                    "cmd1": frame.cmd1,
                    "data": frame.data.hex(),
                }
            )
            + "\n"
        )
        self.capture.flush()

    def observe(self, frame):
        event = self.registry.event(frame)
        if event:
            event["last_observed_unix_ms"] = int(time.time() * 1000)
            write_json(self.registry_path, self.registry.data)
            self.emit("device", event)

    def save_info(self, info):
        self.catalog.check_network(info["network"])
        self.registry.network(info["network"])
        write_json(self.registry_path, self.registry.data)

    def __exit__(self, *_):
        try:
            if self.radio.pairing_open and not self.session.poisoned:
                self.radio.close_pairing()
        finally:
            self.stack.close()
