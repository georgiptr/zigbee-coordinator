"""Existing-network On/Off commissioning. Never creates/resets/flashes a network."""

from time import monotonic_ns

from .protocol import (
    ProtocolError,
    Reader,
    Rejected,
    UncertainOutcome,
    ieee_bytes,
    short_bytes,
    success,
)


def descriptor(payload, address, endpoint):
    data = Reader(payload)
    if data.u16() != address:
        raise ProtocolError("wrong descriptor source")
    success(data.u8())
    if data.u16() != address:
        raise ProtocolError("wrong descriptor address")
    body = Reader(data.take(data.u8()))
    actual, profile, device = body.u8(), body.u16(), body.u16()
    body.u8()
    inputs = [body.u16() for _ in range(body.u8())]
    outputs = [body.u16() for _ in range(body.u8())]
    if actual != endpoint:
        raise ProtocolError("wrong descriptor endpoint")
    return {
        "endpoint": actual,
        "profile": profile,
        "device": device,
        "inputs": inputs,
        "outputs": outputs,
    }


def table_page(payload, kind):
    data = Reader(payload)
    data.u16()
    success(data.u8(), f"{kind} table")
    total, start, count = data.u8(), data.u8(), data.u8()
    entries = []
    for _ in range(count):
        if kind == "neighbors":
            data.ieee()
            ieee, address, flags = data.ieee(), data.u16(), data.u8()
            data.u8()
            entries.append(
                {
                    "ieee": ieee,
                    "short_address": address,
                    "device_type": flags & 3,
                    "relationship": (flags >> 4) & 7,
                    "depth": data.u8(),
                    "lqi": data.u8(),
                }
            )
        else:
            source, endpoint, cluster, mode = data.ieee(), data.u8(), data.u16(), data.u8()
            if mode == 1:
                destination, destination_endpoint = f"group:{data.u16():04x}", None
            elif mode == 3:
                destination, destination_endpoint = data.ieee(), data.u8()
            else:
                raise ProtocolError(f"unsupported binding address mode {mode}")
            entries.append(
                {
                    "source_ieee": source,
                    "source_endpoint": endpoint,
                    "cluster": cluster,
                    "destination": destination,
                    "destination_endpoint": destination_endpoint,
                }
            )
    return total, start, entries


class PartialRemap(ProtocolError):
    def __init__(self, error):
        super().__init__(
            f"new binding acknowledged; old removal unconfirmed: {error}; inspect before retrying"
        )


class Coordinator:
    def __init__(self, session, catalog, *, allow_writes=False):
        self.session = session
        self.catalog = catalog
        self.allow_writes = allow_writes
        self.pairing_open = False

    def identity(self):
        local = Reader(self.session.request(7, 0))
        success(local.u8())
        return local.ieee()

    def info(self):
        self.session.request(1, 1)
        version = self.session.request(1, 2)
        data = Reader(version)
        transport, product = data.u8(), data.u8()
        release = ".".join(str(data.u8()) for _ in range(3))
        build = int.from_bytes(data.take(4), "little")
        ieee = self.identity()
        network = Reader(self.session.request(5, 0x50))
        address, state, pan, _parent = network.u16(), network.u8(), network.u16(), network.u16()
        extended = network.ieee()
        network.ieee()
        channel = network.u8()
        return {
            "transport_revision": transport,
            "product": product,
            "release": release,
            "build": build,
            "network": {
                "coordinator_ieee": ieee,
                "short_address": address,
                "state": state,
                "pan_id": pan,
                "extended_pan_id": extended,
                "channel": channel,
            },
        }

    def writable(self):
        if not self.allow_writes:
            raise ProtocolError("device writes require --apply with --live or --remote")

    def ready(self):
        self.writable()
        self.catalog.check_network(self.info()["network"], active=True)

    def power(self, name, state):
        self.ready()
        commands = {"off": 0, "on": 1}
        if state not in commands:
            raise ProtocolError("power state must be on or off")
        target = self.locate(name)
        if target["short_address"] == 0:
            raise ProtocolError("power requires a Zigbee end device or router")
        self.check_endpoint(self.endpoint(target), "inputs")
        transaction = (monotonic_ns() // 1_000_000) & 0xFF
        packet = short_bytes(target["short_address"]) + bytes(
            [
                target["endpoint"],
                1,
                6,
                0,
                transaction,
                0x10,
                30,
                3,
                0x11,
                transaction,
                commands[state],
            ]
        )
        since = self.session.sequence
        self.session.status(4, 1, packet)
        confirmation = self.session.wait(
            since,
            lambda frame: (
                frame.cmd0 == 0x44
                and frame.cmd1 == 0x80
                and frame.data[1:] == bytes([1, transaction])
            ),
        )
        success(Reader(confirmation.data).u8(), "power delivery")
        return {"ieee": target["ieee"], "state": state, "delivered": True}

    def zdo(self, command, reply, address, extra=b""):
        since = self.session.sequence
        self.session.status(5, command, short_bytes(address) + extra)
        frame = self.session.wait(
            since,
            lambda f: f.cmd0 == 0x45 and f.cmd1 == reply and f.data[:2] == short_bytes(address),
        )
        data = Reader(frame.data)
        data.u16()
        success(data.u8())
        return frame.data

    def locate(self, name):
        target = self.catalog.device(name)
        if target["ieee"] == self.catalog.data["network"]["coordinator_ieee"]:
            return {**target, "short_address": 0}
        since = self.session.sequence
        self.session.status(5, 0, ieee_bytes(target["ieee"]) + b"\0\0")
        frame = self.session.wait(
            since,
            lambda f: (
                f.cmd0 == 0x45
                and f.cmd1 == 0x80
                and (f.data[1:9] == ieee_bytes(target["ieee"]) or (f.data and f.data[0]))
            ),
        )
        data = Reader(frame.data)
        success(data.u8(), "network address lookup")
        if data.ieee() != target["ieee"]:
            raise ProtocolError("address lookup returned another IEEE identity")
        target["short_address"] = data.u16()
        short_bytes(target["short_address"])
        return target

    def endpoint(self, target):
        address, endpoint = target["short_address"], target["endpoint"]
        return descriptor(
            self.zdo(4, 0x84, address, short_bytes(address) + bytes([endpoint])), address, endpoint
        )

    def interview(self, name):
        target = self.locate(name)
        address = target["short_address"]
        response = Reader(self.zdo(5, 0x85, address, short_bytes(address)))
        response.take(3)
        if response.u16() != address:
            raise ProtocolError("wrong endpoint-list address")
        endpoints = response.take(response.u8())
        return {
            **target,
            "endpoints": [self.endpoint({**target, "endpoint": ep}) for ep in endpoints],
        }

    def table(self, name, kind):
        if kind not in ("bindings", "neighbors"):
            raise ProtocolError("unknown table kind")
        target = self.locate(name)
        address = target["short_address"]
        start, entries = 0, []
        while True:
            command, reply = (0x33, 0xB3) if kind == "bindings" else (0x31, 0xB1)
            payload = self.zdo(command, reply, address, bytes([start]))
            total, returned_start, page = table_page(payload, kind)
            if returned_start != start or start + len(page) > total:
                raise ProtocolError("inconsistent table page")
            entries.extend(page)
            if len(entries) == total:
                return entries
            if not page:
                raise ProtocolError("empty incomplete table page")
            start = len(entries)

    def start(self):
        self.writable()
        self.catalog.check_network(self.info()["network"])
        length = Reader(self.session.request(1, 0x13, b"\x21\0")).u16()
        if not length:
            raise ProtocolError("no saved network; network creation is outside this tool's scope")
        if self.info()["network"]["state"] != 9:
            startup = self.session.request(1, 8, b"\x03\0\0")
            if startup != b"\0\x01\0":
                raise ProtocolError("unsafe or unreadable startup option; inspect before restoring")
            since = self.session.sequence
            reply = self.session.request(5, 0x40, b"\0\0", timeout=45)
            success(Reader(reply).u8(), "restore saved network")
            self.session.wait(
                since, lambda f: (f.cmd0, f.cmd1, f.data) == (0x45, 0xC0, b"\x09"), 45
            )
        registration = bytes.fromhex("01040105000000040000010003000600040000030004000600")
        response = Reader(self.session.request(4, 0, registration)).u8()
        if response:
            existing = self.endpoint({"short_address": 0, "endpoint": 1})
            self.check_endpoint(existing, "inputs")
            self.check_endpoint(existing, "outputs")
        self.close_pairing()
        network = self.info()["network"]
        self.catalog.check_network(network, active=True)
        return network

    def pair(self, router=None, seconds=120):
        if not 1 <= seconds <= 120:
            raise ProtocolError("pairing window must be 1..120 seconds")
        self.ready()
        if router is None:
            router = self.catalog.data.get("pairing_router", "lamp")
        target = self.locate(router)
        address = target["short_address"]
        since = self.session.sequence
        self.session.status(5, 0x36, b"\x02" + short_bytes(address) + bytes([seconds, 1]))
        self.pairing_open = True
        frame = self.session.wait(
            since, lambda f: (f.cmd0, f.cmd1) == (0x45, 0xB6) and f.data[:2] == short_bytes(address)
        )
        success(Reader(frame.data[2:]).u8(), "router permit-join")
        return {"seconds": seconds, "router": target["ieee"], "parent_choice_guaranteed": False}

    def close_pairing(self):
        self.writable()
        self.session.status(5, 0x36, b"\x0f\xfc\xff\0\x01")
        self.pairing_open = False

    @staticmethod
    def check_endpoint(value, direction):
        if value["profile"] != 0x0104 or 6 not in value[direction]:
            raise ProtocolError(f"endpoint does not advertise HA On/Off {direction}")

    def binding_targets(self, source, destination):
        source, destination = self.locate(source), self.locate(destination)
        if source["ieee"] == destination["ieee"]:
            raise ProtocolError("source and destination must differ")
        self.check_endpoint(self.endpoint(source), "outputs")
        self.check_endpoint(self.endpoint(destination), "inputs")
        return source, destination

    def change_binding(self, source, destination, *, remove=False):
        self.ready()
        source, destination = self.binding_targets(source, destination)
        extra = (
            ieee_bytes(source["ieee"])
            + bytes([source["endpoint"]])
            + b"\x06\0\x03"
            + ieee_bytes(destination["ieee"])
            + bytes([destination["endpoint"]])
        )
        self.zdo(0x22 if remove else 0x21, 0xA2 if remove else 0xA1, source["short_address"], extra)
        return {
            "operation": "unbind" if remove else "bind",
            "source": source["ieee"],
            "destination": destination["ieee"],
            "acknowledged": True,
            "physical_verified": False,
        }

    def remap(self, source, old, new):
        self.ready()
        if self.catalog.device(old)["ieee"] == self.catalog.device(new)["ieee"]:
            raise ProtocolError("old and new destinations must differ")
        self.binding_targets(source, old)
        self.binding_targets(source, new)
        added = self.change_binding(source, new)
        try:
            removed = self.change_binding(source, old, remove=True)
        except UncertainOutcome as error:
            raise UncertainOutcome(str(PartialRemap(error))) from error
        except ProtocolError as error:
            raise PartialRemap(error) from error
        return {"added": added, "removed": removed, "physical_verified": False}

    def verify(self, source, destination):
        source_ref, target = self.binding_targets(source, destination)
        result = {"physical_verification_required": True}
        try:
            entries = self.table(source, "bindings")
            result["binding_confirmed"] = any(
                e["source_ieee"] == source_ref["ieee"]
                and e["source_endpoint"] == source_ref["endpoint"]
                and e["cluster"] == 6
                and e["destination"] == target["ieee"]
                and e["destination_endpoint"] == target["endpoint"]
                for e in entries
            )
        except Rejected as error:
            result.update(binding_confirmed=None, binding_table_status=f"0x{error.status:02x}")
        entries = self.table(destination, "neighbors")
        result["parent_is_destination"] = any(
            e["ieee"] == source_ref["ieee"] and e["relationship"] == 1 for e in entries
        )
        return result
