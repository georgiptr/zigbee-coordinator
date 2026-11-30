import copy
import unittest
from unittest.mock import Mock

from zigbee_tools.detection import detect
from zigbee_tools.protocol import ProtocolError, UncertainOutcome


class DetectionTests(unittest.TestCase):
    def setUp(self):
        self.ieee = "0011223344556677"
        self.catalog = {
            "network": {"coordinator_ieee": self.ieee},
            "coordinator_usb": {"vid": 0x10C4, "pid": 0xEA60},
        }
        self.candidate = {"port": "COM17", "vid": 0x10C4, "pid": 0xEA60}
        self.unrelated = {"port": "COM3", "vid": 0x1A86, "pid": 0x55D3}

    def test_absent_dongle_does_not_probe_unrelated_or_unidentified_ports(self):
        identify = Mock()
        for available in ([], [self.unrelated, {"port": "COM5", "vid": None, "pid": None}]):
            with self.subTest(available=available):
                result = detect(self.catalog, available, identify)
                self.assertEqual(result["status"], "not_detected")
                self.assertIs(result["connected"], False)
                self.assertIsNone(result["port"])
                self.assertEqual(result["other_ports"], available)
        identify.assert_not_called()

    def test_saved_ieee_identifies_dongle_after_port_changes(self):
        identify = Mock(return_value="00:11:22:33:44:55:66:77")
        available = [self.unrelated, self.candidate]
        before = copy.deepcopy(available)
        result = detect(self.catalog, available, identify)
        self.assertEqual(result["status"], "connected")
        self.assertIs(result["connected"], True)
        self.assertEqual(result["port"], "COM17")
        self.assertEqual(result["candidates"][0]["coordinator_ieee"], self.ieee)
        self.assertEqual(available, before)
        identify.assert_called_once_with("COM17")

    def test_same_usb_chip_with_different_radio_is_not_our_dongle(self):
        identify = Mock(return_value="8899aabbccddeeff")
        result = detect(self.catalog, [self.candidate], identify)
        self.assertIs(result["connected"], False)
        self.assertEqual(result["status"], "not_detected")
        self.assertEqual(result["candidates"][0]["status"], "different_device")

    def test_busy_disconnected_timeout_and_malformed_identity_are_inconclusive(self):
        for error in (OSError("busy"), UncertainOutcome("timeout"), ProtocolError("truncated")):
            with self.subTest(error=error):
                identify = Mock(side_effect=error)
                result = detect(self.catalog, [self.candidate], identify)
                self.assertEqual(result["status"], "unverified")
                self.assertIsNone(result["connected"])
                self.assertIsNone(result["port"])
                self.assertEqual(result["candidates"][0]["error"], str(error))
                identify.assert_called_once()
        result = detect(self.catalog, [self.candidate], Mock(return_value="invalid"))
        self.assertEqual(result["status"], "unverified")

    def test_multiple_candidates_select_by_ieee_and_keep_failed_probe_visible(self):
        second = {**self.candidate, "port": "COM18"}
        for response in ("8899aabbccddeeff", OSError("busy")):
            with self.subTest(response=response):
                result = detect(
                    self.catalog,
                    [self.candidate, second],
                    Mock(side_effect=[response, self.ieee]),
                )
                self.assertEqual(result["status"], "connected")
                self.assertEqual(result["port"], "COM18")
                self.assertEqual(len(result["candidates"]), 2)
        result = detect(self.catalog, [self.candidate, second], Mock(return_value=self.ieee))
        self.assertEqual(result["status"], "ambiguous")
        self.assertIs(result["connected"], True)
        self.assertIsNone(result["port"])

    def test_missing_or_invalid_usb_profile_fails_before_probing(self):
        for usb in (None, {}, {"vid": "10c4", "pid": 0xEA60}, {"vid": True, "pid": -1}):
            with self.subTest(usb=usb):
                identify = Mock()
                with self.assertRaisesRegex(ProtocolError, "coordinator_usb"):
                    detect({**self.catalog, "coordinator_usb": usb}, [self.candidate], identify)
                identify.assert_not_called()
