import unittest
from pathlib import Path

from support import temporary_directory

from zigbee_tools.protocol import Frame, ProtocolError, ieee_bytes
from zigbee_tools.simulator import development_catalog
from zigbee_tools.state import Catalog, Registry, read_json, write_json


def network(state=9):
    return {**development_catalog()["network"], "state": state, "short_address": 0}


class StateTests(unittest.TestCase):
    def test_friendly_names_preserve_aliases_and_reject_ambiguity(self):
        data = development_catalog()
        data["devices"]["lamp"]["name"] = "Kitchen lamp"
        catalog = Catalog(data)
        self.assertEqual(catalog.device("kitchen LAMP"), catalog.device("lamp"))
        for name in ("", "COORDINATOR", "button1", "Kitchen lamp"):
            data["devices"]["lamp2"]["name"] = name
            with self.assertRaisesRegex(ProtocolError, "device name"):
                Catalog(data)

    def test_catalog_aliases_raw_ieee_endpoints_and_network_guard(self):
        catalog = Catalog(development_catalog())
        self.assertEqual(catalog.device("lamp")["endpoint"], 1)
        self.assertEqual(catalog.device("0011223344556601")["ieee"], catalog.device("lamp")["ieee"])
        catalog.check_network(network(), active=True)
        catalog.check_network(network(0))
        with self.assertRaises(ProtocolError):
            catalog.check_network(network(0), active=True)
        with self.assertRaises(ProtocolError):
            catalog.check_network({**network(), "pan_id": 9})
        data = development_catalog()
        data["devices"]["lamp"]["endpoint"] = 0
        with self.assertRaises(ProtocolError):
            Catalog(data)

    def test_restart_sentinels_preserve_legacy_registry(self):
        registry = Registry()
        registry.network(network())
        registry.observe("0011223344556602", 2, parent=0, capabilities=128)
        original = registry.data.copy()
        registry.network({**network(0), "pan_id": 0xFFFE, "channel": 0, "short_address": 0xFFFE})
        self.assertEqual(registry.data, original)
        registry.network(network())
        self.assertEqual(len(registry.data["devices"]), 1)
        with self.assertRaises(ProtocolError):
            registry.network({**network(), "pan_id": 5})
        with self.assertRaises(ProtocolError):
            Registry({"schema": 2})

    def test_observations_preserve_join_history_and_unrelated_fields(self):
        ieee = "0011223344556602"
        registry = Registry()
        joined = b"\x02\0" + ieee_bytes(ieee) + b"\x01\0"
        self.assertEqual(registry.event(Frame(0x45, 0xCA, joined))["join_reported_parent"], 1)
        announcement = b"\0\0\x02\0" + ieee_bytes(ieee) + b"\x80"
        self.assertEqual(registry.event(Frame(0x45, 0xC1, announcement))["capabilities"], 128)
        registry.observe(ieee, 3)
        self.assertEqual(registry.data["devices"][ieee]["join_reported_parent"], 1)
        self.assertIsNone(registry.event(Frame(0x61, 1)))
        self.assertIsNone(registry.event(Frame(0x45, 0xC0, b"\x09")))
        with self.assertRaises(ProtocolError):
            registry.event(Frame(0x45, 0xCA, b""))

    def test_json_roundtrip_replacement_and_corrupt_file_is_not_defaulted(self):
        with temporary_directory() as folder:
            path = Path(folder) / "state.json"
            write_json(path, {"schema": 1})
            write_json(path, {"schema": 1, "retained": "yes"})
            self.assertEqual(read_json(path)["retained"], "yes")
            self.assertFalse(path.with_suffix(".json.tmp").exists())
            path.write_text("broken", encoding="utf-8")
            with self.assertRaises(ValueError):
                read_json(path)
