import contextlib
import io
import json
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from support import temporary_directory

from zigbee_tools import cli
from zigbee_tools.io import InstanceLock, Runtime, SerialTransport, detect_dongle, ports
from zigbee_tools.protocol import ProtocolError, UncertainOutcome
from zigbee_tools.simulator import Simulator, development_catalog


class RuntimeTests(unittest.TestCase):
    def setUp(self):
        self.folder = temporary_directory()
        self.addCleanup(self.folder.cleanup)
        self.root = Path(self.folder.name)
        (self.root / "pyproject.toml").write_text(
            '[project]\nversion = "1.0.0"\n', encoding="utf-8"
        )
        (self.root / "devices.json").write_text(json.dumps(development_catalog()), encoding="utf-8")

    def invoke(self, args, text=""):
        output = io.StringIO()
        with (
            patch.object(cli, "ROOT", self.root),
            patch("sys.stdin", io.StringIO(text)),
            contextlib.redirect_stdout(output),
        ):
            result = cli.main(args)
        return result, output.getvalue()

    def test_help_version_and_default_never_open_serial(self):
        with patch("serial.Serial") as serial:
            status, output = self.invoke([])
            self.assertEqual(status, 0)
            self.assertIn("synthetic", output)
            status, output = self.invoke(["ports"])
            self.assertEqual(status, 0)
            self.assertIn("SIMULATED", output)
            with patch("serial.tools.list_ports.comports") as comports:
                status, output = self.invoke(["detect"])
                self.assertEqual(status, 0)
                self.assertIn("DEVELOPMENT", output)
                self.assertEqual(json.loads(output)["value"]["port"], "SIMULATED")
                comports.assert_not_called()
            version = io.StringIO()
            with (
                patch.object(cli, "ROOT", self.root),
                contextlib.redirect_stdout(version),
                self.assertRaises(SystemExit) as exit,
            ):
                cli.main(["--version"])
            self.assertEqual(exit.exception.code, 0)
            self.assertEqual(version.getvalue().strip(), "Zigbee Configurator 1.0.0")
            status, output = self.invoke(["info"])
            self.assertEqual(status, 0)
            self.assertIn("DEVELOPMENT", output)
            serial.assert_not_called()
        self.assertFalse((self.root / "homeautomation-registry.json").exists())
        self.assertTrue((self.root / ".development" / "homeautomation-registry.json").exists())

    def test_shell_workflow_handles_events_and_known_device_limitations(self):
        text = "\nhelp\nstart\nsimulate-join button1\ninterview button1\npair lamp 1\nclose\nbind button1 lamp\nverify button1 lamp\nremap button1 lamp lamp2\nunbind button1 lamp2\nunknown\nlisten -1\nquit\n"
        status, output = self.invoke(["shell"], text)
        self.assertEqual(status, 0)
        self.assertIn('"event": "device"', output)
        self.assertIn('"binding_table_status": "0x8b"', output)
        self.assertIn('"event": "remap"', output)
        self.assertIn('"event": "error"', output)
        self.assertTrue((self.root / ".development" / ".zigbee.lock").exists())
        with InstanceLock(self.root / ".development" / ".zigbee.lock"):
            pass

    def test_batch_stops_at_first_error_and_exit_closes_pairing(self):
        status, output = self.invoke(
            ["batch"], "\nstart\npair lamp 1\nbad-command\nbind button1 lamp\n"
        )
        self.assertEqual(status, 1)
        self.assertNotIn('"event": "bind"', output)
        with Runtime(self.root) as runtime:
            runtime.radio.start()
            runtime.radio.pair(seconds=1)
        self.assertTrue(runtime.transport.closed)
        closing = [f for f in runtime.transport.writes if (f.cmd0, f.cmd1) == (0x25, 0x36)][-1]
        self.assertEqual(closing.data[3], 0)
        status, _ = self.invoke(["batch"], "start\nquit\nbad-command\n")
        self.assertEqual(status, 0)
        self.assertEqual(self.invoke(["shell"], "")[0], 0)

    def test_shell_reports_bad_quoting_and_can_accept_the_next_command(self):
        status, output = self.invoke(["shell"], 'bind "button1\ninfo\nquit\n')
        self.assertEqual(status, 0)
        events = [json.loads(line) for line in output.splitlines()]
        self.assertTrue(any(e["event"] == "error" for e in events))
        self.assertEqual(sum(e["event"] == "info" for e in events), 2)
        self.assertEqual(events[-1]["event"], "quit")

    def test_development_and_normal_locks_and_data_are_separate(self):
        with patch(
            "zigbee_tools.io.SerialTransport",
            side_effect=lambda _: Simulator(development_catalog()),
        ):
            with Runtime(self.root, live=True, port="FAKE", data_dir=self.root) as normal:
                with Runtime(self.root, data_dir=self.root) as development:
                    self.assertNotEqual(normal.directory, development.directory)
                    self.assertFalse(normal.radio.allow_writes)
                    self.assertTrue(development.radio.allow_writes)
                with self.assertRaises(ProtocolError):
                    with Runtime(self.root, live=True, port="FAKE"):
                        pass
            with Runtime(self.root, live=True, port="FAKE", apply=True) as normal:
                normal.radio.start()

    def test_init_and_operation_errors_release_resources(self):
        with self.assertRaises(ProtocolError):
            with Runtime(self.root, live=True):
                pass
        with InstanceLock(self.root / ".zigbee.lock"):
            pass
        with Runtime(self.root) as runtime:
            runtime.radio.pairing_open = True
            runtime.session.poisoned = True
        self.assertTrue(runtime.transport.closed)
        real_execute = cli.execute

        def abort(runtime, args):
            if args == ["abort"]:
                raise UncertainOutcome("uncertain")
            return real_execute(runtime, args)

        with patch.object(cli, "execute", side_effect=abort):
            self.assertEqual(self.invoke(["shell"], "abort\nquit\n")[0], 1)
        with patch.object(cli, "execute", side_effect=KeyboardInterrupt):
            self.assertEqual(self.invoke(["info"])[0], 130)
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.invoke(["--live", "info"])

    def test_serial_adapter_configuration_and_close_on_failed_open(self):
        device = SimpleNamespace(
            open=Mock(), close=Mock(), read=Mock(return_value=b"x"), write=Mock(return_value=1)
        )
        with patch("serial.Serial", return_value=device) as serial:
            adapter = SerialTransport("COM99")
            self.assertFalse(device.dtr)
            self.assertFalse(device.rts)
            self.assertEqual(device.port, "COM99")
            self.assertIsNone(serial.call_args.kwargs["port"])
            self.assertEqual(adapter.read(1), b"x")
            self.assertEqual(adapter.write(b"x"), 1)
            adapter.close()
            device.open.side_effect = OSError("absent")
            with self.assertRaises(OSError):
                SerialTransport("COM99")
            self.assertEqual(device.close.call_count, 2)
        with patch(
            "serial.tools.list_ports.comports",
            return_value=[
                SimpleNamespace(
                    device="COM99", description="fake", vid=1, pid=2, serial_number="serial"
                )
            ],
        ):
            self.assertEqual(ports()[0]["pid"], 2)
            self.assertEqual(ports()[0]["serial_number"], "serial")
        with patch.object(cli, "ports", return_value=[]):
            self.assertEqual(self.invoke(["--live", "ports"])[0], 0)

    def test_live_detection_skips_unrelated_ports_and_preserves_records(self):
        available = [{"port": "COM3", "vid": 0x1A86, "pid": 0x55D3}]
        with (
            patch("zigbee_tools.io.ports", return_value=available),
            patch("serial.Serial") as serial,
        ):
            status, output = self.invoke(["--live", "detect"])
            self.assertEqual(status, 0)
            self.assertEqual(json.loads(output)["value"]["status"], "not_detected")
            serial.assert_not_called()
        self.assertFalse((self.root / ".zigbee.lock").exists())
        self.assertFalse((self.root / "homeautomation-registry.json").exists())

    def test_live_detection_only_reads_identity_and_releases_port_and_lock(self):
        catalog = development_catalog()
        available = [{"port": "COM17", **catalog["coordinator_usb"]}]
        simulator = Simulator(catalog)
        registry = self.root / "homeautomation-registry.json"
        registry.write_text('{"private": "preserve exactly"}', encoding="utf-8")
        original_catalog = (self.root / "devices.json").read_bytes()
        with (
            patch("zigbee_tools.io.ports", return_value=available),
            patch("zigbee_tools.io.SerialTransport", return_value=simulator) as serial,
        ):
            status, output = self.invoke(["--live", "detect"])
        result = json.loads(output)["value"]
        self.assertEqual(status, 0)
        self.assertEqual(result["status"], "connected")
        self.assertEqual(result["port"], "COM17")
        serial.assert_called_once_with("COM17")
        self.assertTrue(simulator.closed)
        self.assertEqual([(f.cmd0, f.cmd1) for f in simulator.writes], [(0x27, 0)])
        self.assertEqual(registry.read_text(encoding="utf-8"), '{"private": "preserve exactly"}')
        self.assertEqual((self.root / "devices.json").read_bytes(), original_catalog)
        self.assertEqual(list(self.root.glob("homeautomation-capture*")), [])
        with InstanceLock(self.root / ".zigbee.lock"):
            pass

    def test_failed_live_detection_is_inconclusive_without_retry_and_unlocks(self):
        available = [{"port": "COM17", **development_catalog()["coordinator_usb"]}]
        directory = self.root / "separate"
        with (
            patch("zigbee_tools.io.ports", return_value=available),
            patch("zigbee_tools.io.SerialTransport", side_effect=OSError("busy")) as serial,
        ):
            status, output = self.invoke(["--live", "--data-dir", str(directory), "detect"])
        self.assertEqual(status, 1)
        self.assertIsNone(json.loads(output)["value"]["connected"])
        serial.assert_called_once()
        with InstanceLock(directory / ".zigbee.lock"):
            pass
        simulator = Simulator(development_catalog())
        with (
            patch("zigbee_tools.io.ports", return_value=available),
            patch("zigbee_tools.io.SerialTransport", return_value=simulator),
            patch(
                "zigbee_tools.coordinator.Coordinator.identity", side_effect=ProtocolError("bad")
            ),
        ):
            self.assertEqual(detect_dongle(self.root, live=True)["status"], "unverified")
        self.assertTrue(simulator.closed)

    def test_detection_refuses_ignored_port_and_write_flags_and_reports_read_errors(self):
        for args in (["--live", "--port", "COM3", "detect"], ["--apply", "detect"]):
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                self.invoke(args)
        with patch("zigbee_tools.io.ports", side_effect=OSError("enumeration failed")):
            status, output = self.invoke(["--live", "detect"])
        self.assertEqual(status, 1)
        self.assertIn("enumeration failed", output)

    def test_listen_bounds_shell_default_pair_and_development_only_command(self):
        with Runtime(self.root) as runtime:
            cli.execute(runtime, ["start"])
            cli.execute(runtime, ["pair", "lamp"])
            self.assertEqual(cli.execute(runtime, ["devices"])["catalog"], runtime.catalog.data)
            self.assertEqual(cli.execute(runtime, ["listen", "0"]), {"listened_seconds": 0})
            with patch.object(cli.time, "monotonic", side_effect=[0, 0, 2]):
                cli.execute(runtime, ["listen", "1"])
            with self.assertRaises(ProtocolError):
                cli.execute(runtime, ["listen", "121"])
            runtime.live = True
            with self.assertRaises(ProtocolError):
                cli.execute(runtime, ["simulate-join", "button1"])
        self.assertEqual(self.invoke(["start"])[0], 0)
        self.assertEqual(self.invoke(["info", "extra"])[0], 1)
