import unittest
from types import SimpleNamespace
from unittest.mock import patch

from zigbee_tools.coordinator import Coordinator, PartialRemap, descriptor, table_page
from zigbee_tools.protocol import (
    Frame,
    ProtocolError,
    Rejected,
    Session,
    UncertainOutcome,
    ieee_bytes,
)
from zigbee_tools.simulator import Simulator, development_catalog
from zigbee_tools.state import Catalog


class CoordinatorTests(unittest.TestCase):
    def test_explicit_power_uses_the_plug_endpoint_and_waits_for_confirmation(self):
        self.assertTrue(self.radio.power("lamp", "on")["delivered"])
        self.assertTrue(self.radio.power("lamp", "off")["delivered"])
        packets = [
            frame.data for frame in self.wire.writes if (frame.cmd0, frame.cmd1) == (0x24, 1)
        ]
        self.assertEqual([packet[-1] for packet in packets], [1, 0])
        self.assertEqual(packets[0][:6], bytes([1, 0, 1, 1, 6, 0]))
        with self.assertRaisesRegex(ProtocolError, "on or off"):
            self.radio.power("lamp", "toggle")
        with self.assertRaisesRegex(ProtocolError, "requires a Zigbee"):
            self.radio.power("coordinator", "on")
        with self.assertRaisesRegex(ProtocolError, "On/Off inputs"):
            self.radio.power("button1", "on")

    def setUp(self):
        self.catalog = Catalog(development_catalog())
        self.wire = Simulator(self.catalog.data)
        self.wire.active = True
        self.radio = Coordinator(Session(self.wire), self.catalog, allow_writes=True)

    def changes(self):
        return [f for f in self.wire.writes if (f.cmd0, f.cmd1) in ((0x25, 0x21), (0x25, 0x22))]

    def test_info_restores_existing_network_and_closes_pairing(self):
        self.wire.active = False
        self.assertEqual(self.radio.info()["network"]["state"], 0)
        result = self.radio.start()
        self.assertEqual(result["state"], 9)
        self.assertFalse(self.radio.pairing_open)
        self.assertEqual(self.radio.start(), result)  # duplicate endpoint checked
        self.assertEqual(sum(f.cmd1 == 0x40 for f in self.wire.writes), 1)

    def test_no_network_creation_or_write_without_authorization(self):
        self.radio.allow_writes = False
        for operation in (self.radio.start, self.radio.close_pairing, self.radio.ready):
            with self.assertRaises(ProtocolError):
                operation()
        self.assertEqual(self.wire.writes, [])
        self.radio.allow_writes = True
        self.wire.active = False
        with self.assertRaisesRegex(ProtocolError, "not running"):
            self.radio.change_binding("button1", "lamp")
        self.assertEqual(self.changes(), [])
        original = self.wire.respond

        def missing_nib(sub, cmd, data):
            return (b"\0\0", None) if (sub, cmd) == (1, 0x13) else original(sub, cmd, data)

        with patch.object(self.wire, "respond", missing_nib):
            with self.assertRaisesRegex(ProtocolError, "no saved network"):
                self.radio.start()

    def test_bind_and_unbind_golden_payload_and_physical_confirmation_boundary(self):
        result = self.radio.change_binding("button1", "lamp")
        self.assertTrue(result["acknowledged"])
        self.assertFalse(result["physical_verified"])
        self.assertEqual(
            self.changes()[0].data.hex(), "0200026655443322110001060003016655443322110001"
        )
        self.radio.change_binding("button1", "lamp", remove=True)
        self.assertEqual(self.changes()[1].cmd1, 0x22)
        self.assertEqual(self.changes()[0].data, self.changes()[1].data)
        self.assertEqual(self.wire.bindings, [])

    def test_identity_capability_and_same_device_guards_precede_bind(self):
        for source, destination in (("lamp", "lamp"), ("lamp", "button1"), ("button1", "button2")):
            with self.assertRaises(ProtocolError):
                self.radio.change_binding(source, destination)
        self.assertEqual(self.changes(), [])
        self.catalog.data["network"]["pan_id"] = 1
        # The adapter owns its own original network metadata in a real session.
        with patch.object(
            self.radio,
            "info",
            return_value={"network": {**self.catalog.data["network"], "pan_id": 2, "state": 9}},
        ):
            with self.assertRaisesRegex(ProtocolError, "differs"):
                self.radio.change_binding("button1", "lamp")
        self.assertEqual(self.changes(), [])

    def test_addresses_are_resolved_from_ieee_again_after_reassignment(self):
        self.wire.nodes[0x1234] = self.wire.nodes.pop(2)
        self.assertEqual(self.radio.interview("button1")["short_address"], 0x1234)
        self.radio.change_binding("button1", "lamp")
        self.assertEqual(self.changes()[-1].data[:2], b"\x34\x12")
        with self.assertRaises(Rejected):
            self.radio.locate("0011223344559999")

    def test_button_can_bind_to_the_coordinator_application_endpoint(self):
        self.radio.start()
        self.assertEqual(self.radio.locate("coordinator")["short_address"], 0)
        self.radio.change_binding("button1", "coordinator")
        self.assertEqual(
            self.changes()[0].data.hex(), "0200026655443322110001060003006655443322110001"
        )

    def test_wrong_lookup_identity_is_not_accepted(self):
        fake = SimpleNamespace(
            sequence=0,
            status=lambda *_: None,
            wait=lambda *_: Frame(0x45, 0x80, b"\0" + ieee_bytes("0011223344559999") + b"\x02\0"),
        )
        with self.assertRaisesRegex(ProtocolError, "another IEEE"):
            Coordinator(fake, self.catalog).locate("button1")

    def test_interview_and_checked_descriptor_truncation(self):
        result = self.radio.interview("button1")
        self.assertIn(6, result["endpoints"][0]["outputs"])
        payload = b"\x01\0\0\x01\0" + self.wire.descriptor(1)
        self.assertIn(6, descriptor(payload, 1, 1)["inputs"])
        for length in range(len(payload)):
            with self.assertRaises(ProtocolError):
                descriptor(payload[:length], 1, 1)
        for address, endpoint in ((2, 1), (1, 2)):
            with self.assertRaises(ProtocolError):
                descriptor(payload, address, endpoint)
        with self.assertRaisesRegex(ProtocolError, "descriptor address"):
            descriptor(payload[:3] + b"\x02\0" + payload[5:], 1, 1)
        with patch.object(self.radio, "zdo", return_value=b"\x02\0\0\x03\0\x01\x01"):
            with self.assertRaisesRegex(ProtocolError, "endpoint-list"):
                self.radio.interview("button1")

    def test_remote_rejection_is_not_synchronous_acceptance(self):
        original = self.wire.respond

        def reject(sub, cmd, payload):
            if (sub, cmd) == (5, 0x21):
                return b"\0", Frame(0x45, 0xA1, payload[:2] + b"\x84")
            return original(sub, cmd, payload)

        with patch.object(self.wire, "respond", reject):
            with self.assertRaises(Rejected):
                self.radio.change_binding("button1", "lamp")
        self.assertEqual(len(self.changes()), 1)

    def test_pairing_is_bounded_and_tracks_open_window(self):
        for seconds in (0, 121):
            with self.assertRaises(ProtocolError):
                self.radio.pair(seconds=seconds)
        self.assertEqual(self.wire.writes, [])
        result = self.radio.pair(seconds=30)
        self.assertEqual(result["seconds"], 30)
        self.assertEqual(result["router"], self.catalog.device("lamp")["ieee"])
        self.assertFalse(result["parent_choice_guaranteed"])
        self.assertTrue(self.radio.pairing_open)
        self.radio.close_pairing()
        self.assertFalse(self.radio.pairing_open)

        self.catalog.data["pairing_router"] = "lamp2"
        result = self.radio.pair(seconds=30)
        self.assertEqual(result["router"], self.catalog.device("lamp2")["ieee"])
        self.radio.close_pairing()

    def test_verify_handles_refused_readback_and_requires_physical_test(self):
        self.radio.change_binding("button1", "lamp")
        result = self.radio.verify("button1", "lamp")
        self.assertIsNone(result["binding_confirmed"])
        self.assertEqual(result["binding_table_status"], "0x8b")
        self.assertTrue(result["parent_is_destination"])
        self.assertTrue(result["physical_verification_required"])
        self.wire.deny_bindings = False
        self.assertTrue(self.radio.verify("button1", "lamp")["binding_confirmed"])
        self.assertFalse(self.radio.verify("button2", "lamp")["binding_confirmed"])
        with self.assertRaises(ProtocolError):
            self.radio.table("lamp", "anything")

    def test_remap_and_partial_failure_do_not_rollback_or_repeat(self):
        self.radio.change_binding("button1", "lamp")
        result = self.radio.remap("button1", "lamp", "lamp2")
        self.assertEqual(result["removed"]["destination"], self.catalog.device("lamp")["ieee"])
        self.assertEqual(len(self.wire.bindings), 1)
        with self.assertRaises(ProtocolError):
            self.radio.remap("button1", "lamp", "lamp")
        with patch.object(
            self.radio, "change_binding", side_effect=[{"acknowledged": True}, Rejected(0x8B)]
        ) as change:
            with self.assertRaisesRegex(PartialRemap, "old removal unconfirmed"):
                self.radio.remap("button1", "lamp2", "lamp")
            self.assertEqual(change.call_count, 2)

    def test_remap_keeps_uncertain_removal_fatal_and_does_not_retry(self):
        with patch.object(
            self.radio,
            "change_binding",
            side_effect=[{"acknowledged": True}, UncertainOutcome("response timeout")],
        ) as change:
            with self.assertRaisesRegex(UncertainOutcome, "old removal unconfirmed"):
                self.radio.remap("button1", "lamp", "lamp2")
            self.assertEqual(change.call_count, 2)

    def test_binding_table_modes_and_pagination_invariants(self):
        source = ieee_bytes(self.catalog.device("button1")["ieee"])
        group = source + b"\x01\x06\0\x01\x42\0"
        direct = (
            source + b"\x01\x06\0\x03" + ieee_bytes(self.catalog.device("lamp")["ieee"]) + b"\x01"
        )
        payload = b"\x02\0\0\x02\0\x02" + group + direct
        total, start, result = table_page(payload, "bindings")
        self.assertEqual((total, start), (2, 0))
        self.assertEqual(result[0]["destination"], "group:0042")
        self.assertEqual(result[1]["destination_endpoint"], 1)
        for length in range(len(payload)):
            with self.assertRaises(ProtocolError):
                table_page(payload[:length], "bindings")
        with self.assertRaises(ProtocolError):
            table_page(b"\x02\0\0\x01\0\x01" + source + b"\x01\x06\0\x09", "bindings")
        all_neighbors = self.wire.respond(5, 0x31, b"\x01\0\0")[1].data
        for length in range(len(all_neighbors)):
            with self.assertRaises(ProtocolError):
                table_page(all_neighbors[:length], "neighbors")
        first, second = all_neighbors[6:28], all_neighbors[28:50]
        with patch.object(
            self.radio,
            "zdo",
            side_effect=[b"\x01\0\0\x02\0\x01" + first, b"\x01\0\0\x02\x01\x01" + second],
        ):
            self.assertEqual(len(self.radio.table("lamp", "neighbors")), 2)
        for payload in (b"\x01\0\0\x01\x01\0", b"\x01\0\0\x01\0\0", b"\x01\0\0\0\0\x01" + first):
            with patch.object(self.radio, "zdo", return_value=payload):
                with self.assertRaises(ProtocolError):
                    self.radio.table("lamp", "neighbors")

    def test_info_reports_truncated_firmware_and_wrong_profile(self):
        with patch.object(self.radio.session, "request", side_effect=[b"", b"\x01"]):
            with self.assertRaises(ProtocolError):
                self.radio.info()
        with self.assertRaises(ProtocolError):
            self.radio.check_endpoint({"profile": 1, "inputs": [6]}, "inputs")
        with self.assertRaises(Rejected):
            self.radio.zdo(0x33, 0xB3, 2, b"\0")
