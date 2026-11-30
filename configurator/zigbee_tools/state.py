"""Device catalog and legacy-compatible observation records (no secret defaults)."""

import copy
import json
from pathlib import Path

from .protocol import ProtocolError, Reader, normalized_ieee


def read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8-sig"))


def write_json(path, value):
    path = Path(path)
    temporary = path.with_suffix(".json.tmp")
    temporary.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


class Catalog:
    def __init__(self, data):
        self.data = copy.deepcopy(data)
        network = self.data["network"]
        for field in ("coordinator_ieee", "extended_pan_id"):
            network[field] = normalized_ieee(network[field])
        self.names = {}
        devices = self.data["devices"]
        reserved = {alias.casefold() for alias in devices} | {"coordinator"}
        for alias, item in devices.items():
            item["ieee"] = normalized_ieee(item["ieee"])
            if not 1 <= item.get("endpoint", 1) <= 240:
                raise ProtocolError("device endpoint must be 1..240")
            if "name" in item:
                name = item["name"]
                if not isinstance(name, str) or not name.strip() or not name.isprintable():
                    raise ProtocolError("device name must be printable and nonempty")
                key = name.strip().casefold()
                if key in reserved or key in self.names:
                    raise ProtocolError(f"ambiguous device name {name!r}")
                self.names[key] = alias

    def device(self, name):
        if name == "coordinator":
            return {"ieee": self.data["network"]["coordinator_ieee"], "endpoint": 1}
        devices = self.data["devices"]
        alias = self.names.get(name.strip().casefold(), name)
        item = devices.get(alias)
        return dict(item) if item else {"ieee": normalized_ieee(name), "endpoint": 1}

    def check_network(self, network, *, active=False):
        fields = ["coordinator_ieee", "extended_pan_id"]
        if network["state"] == 9:
            fields += ["pan_id", "channel"]
        if any(network[k] != self.data["network"][k] for k in fields):
            raise ProtocolError(
                "radio network differs from devices.json; do not reset or overwrite it"
            )
        if active and network["state"] != 9:
            raise ProtocolError("network is not running; restore it with start")


class Registry:
    def __init__(self, data=None):
        self.data = copy.deepcopy(
            {"schema": 1, "network": None, "devices": {}} if data is None else data
        )
        if self.data.get("schema") != 1:
            raise ProtocolError("unsupported registry schema")

    def network(self, observed):
        if observed["state"] != 9:
            return
        previous = self.data["network"]
        if previous and any(
            previous[key] != observed[key]
            for key in ("coordinator_ieee", "extended_pan_id", "pan_id")
        ):
            raise ProtocolError("saved registry belongs to another network; preserve it")
        self.data["network"] = dict(observed)

    def observe(self, ieee, address, *, parent=None, capabilities=None):
        device = self.data["devices"].setdefault(ieee, {"ieee": ieee, "interview": None})
        device["short_address"] = address
        if parent is not None:
            device["join_reported_parent"] = parent
        if capabilities is not None:
            device["capabilities"] = capabilities

    def event(self, frame):
        if frame.cmd0 != 0x45 or frame.cmd1 not in (0xC1, 0xCA):
            return None
        data = Reader(frame.data)
        if frame.cmd1 == 0xC1:
            data.u16()
            address, ieee, capabilities = data.u16(), data.ieee(), data.u8()
            self.observe(ieee, address, capabilities=capabilities)
        else:
            address, ieee, parent = data.u16(), data.ieee(), data.u16()
            self.observe(ieee, address, parent=parent)
        return self.data["devices"][ieee]
