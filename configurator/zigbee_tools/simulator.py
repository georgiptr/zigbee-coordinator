"""Synthetic wire adapter. Contains no serial imports or real device identities."""

import time

from .protocol import Decoder, Frame, Reader, ieee_bytes, short_bytes


def development_catalog():
    return {
        "coordinator_usb": {"vid": 65535, "pid": 65535, "model": "Synthetic coordinator"},
        "network": {
            "coordinator_ieee": "0011223344556600",
            "extended_pan_id": "001122334455eeff",
            "pan_id": 0x1234,
            "channel": 20,
        },
        "devices": {
            "lamp": {"ieee": "0011223344556601", "endpoint": 1, "kind": "lamp"},
            "button1": {"ieee": "0011223344556602", "endpoint": 1, "kind": "button"},
            "button2": {"ieee": "0011223344556603", "endpoint": 1, "kind": "button"},
            "lamp2": {"ieee": "0011223344556604", "endpoint": 1, "kind": "lamp"},
        },
    }


class Simulator:
    def __init__(self, catalog):
        self.catalog = catalog
        self.nodes = {i + 1: dict(item) for i, item in enumerate(catalog["devices"].values())}
        self.nodes[0] = {
            "ieee": catalog["network"]["coordinator_ieee"],
            "endpoint": 1,
            "kind": "coordinator",
        }
        self.active = False
        self.registered = False
        self.deny_bindings = True
        self.bindings = []
        self.incoming = bytearray()
        self.writes = []
        self.closed = False

    def read(self, count):
        if not self.incoming:
            time.sleep(0.02)
        value = bytes(self.incoming[:count])
        del self.incoming[:count]
        return value

    def close(self):
        self.closed = True

    def emit(self, frame):
        self.incoming.extend(frame.encode())

    def write(self, packet):
        (frame,) = Decoder().feed(packet)
        self.writes.append(frame)
        subsystem, command = frame.cmd0 & 31, frame.cmd1
        reply, callback = self.respond(subsystem, command, frame.data)
        self.emit(Frame(0x60 | subsystem, command, reply))
        if callback:
            self.emit(callback)
        return len(packet)

    def descriptor(self, address):
        kind = self.nodes[address]["kind"]
        inputs = [0, 3, 1] if kind == "button" else [0, 3, 6]
        outputs = [6, 3] if kind in ("button", "coordinator") else [3]
        body = (
            b"\x01\x04\x01\0\0\0"
            + bytes([len(inputs)])
            + b"".join(x.to_bytes(2, "little") for x in inputs)
        )
        body += bytes([len(outputs)]) + b"".join(x.to_bytes(2, "little") for x in outputs)
        return bytes([len(body)]) + body

    def respond(self, subsystem, command, payload):
        network = self.catalog["network"]
        if subsystem == 1:
            return {
                1: b"\x59\x06",
                2: bytes.fromhex("0201020701d1fe340100"),
                8: b"\0\x01\0",
                0x13: b"\x70\0",
            }.get(command, b"\x84"), None
        if (subsystem, command) == (7, 0):
            return b"\0" + ieee_bytes(network["coordinator_ieee"]) + b"\0\0\x07" + bytes(
                [9 if self.active else 0, 0]
            ), None
        if (subsystem, command) == (4, 0):
            status, self.registered = (0xD0 if self.registered else 0), True
            return bytes([status]), None
        if (subsystem, command) == (4, 1):
            return b"\0", Frame(0x44, 0x80, bytes([0, payload[3], payload[6]]))
        if subsystem != 5:
            return b"\x84", None
        if command == 0x50:
            return (
                b"\0\0"
                + bytes([9 if self.active else 0])
                + network["pan_id"].to_bytes(2, "little")
                + b"\0\0"
                + ieee_bytes(network["extended_pan_id"])
                + b"\0" * 8
                + bytes([network["channel"]])
            ), None
        if command == 0x40:
            self.active = True
            return b"\0", Frame(0x45, 0xC0, b"\x09")
        if command == 0:
            ieee = Reader(payload).ieee()
            address = next(
                (address for address, node in self.nodes.items() if node["ieee"] == ieee), 0xFFFE
            )
            status = 0 if address != 0xFFFE else 0x81
            return b"\0", Frame(
                0x45,
                0x80,
                bytes([status]) + ieee_bytes(ieee) + address.to_bytes(2, "little") + b"\0\0",
            )
        if command == 0x36:
            address = int.from_bytes(payload[1:3], "little")
            return b"\0", Frame(0x45, 0xB6, address.to_bytes(2, "little") + b"\0")
        address = int.from_bytes(payload[:2], "little")
        prefix = short_bytes(address) + b"\0"
        if command == 4:
            return b"\0", Frame(
                0x45, 0x84, prefix + short_bytes(address) + self.descriptor(address)
            )
        if command == 5:
            return b"\0", Frame(0x45, 0x85, prefix + short_bytes(address) + b"\x01\x01")
        if command in (0x21, 0x22):
            body = payload[2:]
            if command == 0x21 and body not in self.bindings:
                self.bindings.append(body)
            if command == 0x22 and body in self.bindings:
                self.bindings.remove(body)
            return b"\0", Frame(0x45, 0xA1 if command == 0x21 else 0xA2, prefix)
        if command == 0x33:
            status = 0x8B if self.deny_bindings else 0
            entries = [
                body
                for body in self.bindings
                if body[:8] == ieee_bytes(self.nodes[address]["ieee"])
            ]
            page = bytes([len(entries), 0, len(entries)]) + b"".join(entries)
            return b"\0", Frame(0x45, 0xB3, short_bytes(address) + bytes([status]) + page)
        if command == 0x31:
            children = (
                [i for i, node in self.nodes.items() if node["kind"] == "button"]
                if self.nodes[address]["kind"] == "lamp"
                else []
            )
            entries = b""
            for child in children:
                entries += (
                    ieee_bytes(network["extended_pan_id"])
                    + ieee_bytes(self.nodes[child]["ieee"])
                    + short_bytes(child)
                    + b"\x12\0\x02\xc0"
                )
            return b"\0", Frame(
                0x45, 0xB1, prefix + bytes([len(children), 0, len(children)]) + entries
            )
        return b"\x84", None

    def announce(self, name):
        ieee = self.catalog["devices"][name]["ieee"]
        address = next(address for address, node in self.nodes.items() if node["ieee"] == ieee)
        self.emit(Frame(0x45, 0xCA, short_bytes(address) + ieee_bytes(ieee) + b"\x01\0"))
