import unittest

from zigbee_tools.protocol import (
    Decoder,
    Frame,
    ProtocolError,
    Reader,
    Rejected,
    Session,
    UncertainOutcome,
    ieee_bytes,
    normalized_ieee,
    short_bytes,
    success,
)


class Wire:
    def __init__(self, reads=()):
        self.reads = list(reads)
        self.writes = []
        self.time = 0

    def read(self, count):
        self.time += 1
        return self.reads.pop(0) if self.reads else b""

    def write(self, packet):
        self.writes.append(packet)
        return len(packet)


class ProtocolTests(unittest.TestCase):
    def test_frame_golden_packet_and_every_fragment_boundary(self):
        golden = bytes.fromhex("fe02610159063d")
        self.assertEqual(Frame(0x61, 1, b"\x59\x06").encode(), golden)
        for split in range(1, len(golden)):
            decoder = Decoder()
            self.assertEqual(decoder.feed(golden[:split]), [])
            self.assertEqual(decoder.feed(golden[split:]), [Frame(0x61, 1, b"\x59\x06")])
        decoder = Decoder()
        frame = Frame(0x45, 1, b"\xfe")
        self.assertEqual(decoder.feed(b"noise\xfe\xff" + frame.encode()), [frame])
        self.assertEqual(decoder.rejected, 1)
        corrupt = bytearray(golden)
        corrupt[-1] ^= 1
        self.assertEqual(decoder.feed(bytes(corrupt) + golden), [Frame(0x61, 1, b"\x59\x06")])
        self.assertEqual(decoder.rejected, 2)
        self.assertEqual(decoder.feed(golden * 2), [Frame(0x61, 1, b"\x59\x06")] * 2)
        with self.assertRaises(ProtocolError):
            Frame(1, 1, bytes(251)).encode()

    def test_checked_bytes_addresses_and_statuses(self):
        wire = bytes.fromhex("8877665544332211")
        self.assertEqual(ieee_bytes("0x11:22:33:44:55:66:77:88"), wire)
        self.assertEqual(normalized_ieee("11-22-33-44-55-66-77-88"), "1122334455667788")
        self.assertEqual(Reader(wire).ieee(), "1122334455667788")
        self.assertEqual(Reader(b"\x34\x12").u16(), 0x1234)
        self.assertEqual(short_bytes(0x1234), b"\x34\x12")
        for value in ("", "gg" * 8, "00" * 9):
            with self.assertRaises(ProtocolError):
                ieee_bytes(value)
        for value in (-1, 0xFFFE, "1234"):
            with self.assertRaises(ProtocolError):
                short_bytes(value)
        for data in (b"", b"\0"):
            with self.assertRaises(ProtocolError):
                Reader(data).take(2)
        with self.assertRaises(ProtocolError):
            Reader(b"x").take(-1)
        success(0)
        self.assertIn("NOT_PERMITTED", str(Rejected(0x8B)))
        self.assertIn("NOT_SUPPORTED", str(Rejected(0x84)))
        with self.assertRaises(Rejected):
            success(0x81)

    def test_callback_before_synchronous_response_is_not_lost(self):
        callback = Frame(0x45, 0xA1, b"\x34\x12\0")
        wire = Wire([callback.encode(), Frame(0x65, 0x21, b"\0").encode()])
        observed = []
        session = Session(wire, clock=lambda: wire.time, observer=observed.append)
        session.status(5, 0x21)
        self.assertEqual(session.wait(0, lambda f: f.cmd1 == 0xA1, 0), callback)
        self.assertEqual(observed[0], callback)
        self.assertEqual(len(wire.writes), 1)

    def test_stale_response_is_excluded_and_timeout_blocks_retry(self):
        stale = Frame(0x61, 1, b"stale")
        wire = Wire([Frame(0x61, 1, b"fresh").encode()])
        session = Session(wire, clock=lambda: wire.time)
        session.events = [(1, stale)]
        session.sequence = 1
        self.assertEqual(session.request(1, 1), b"fresh")
        with self.assertRaises(UncertainOutcome):
            session.wait(session.sequence, lambda _: False, 0)
        with self.assertRaises(UncertainOutcome):
            session.send(Frame(0x21, 1))
        self.assertEqual(len(wire.writes), 1)
        session.discard_events()
        self.assertEqual(session.events, [])

    def test_radio_rejection_and_truncated_status(self):
        for reply, expected in (
            (Frame(0x60, 0, b"bad"), ProtocolError),
            (Frame(0x61, 1), ProtocolError),
            (Frame(0x61, 1, b"\x84"), Rejected),
        ):
            wire = Wire([reply.encode()])
            with self.assertRaises(expected):
                Session(wire).status(1, 1)

    def test_reset_overflow_and_observer_failures_stop_session(self):
        for frame, configure in (
            (Frame(0x41, 0x80), lambda s: None),
            (Frame(0x45, 1), lambda s: setattr(s, "events", [(0, Frame(0, 0))] * 512)),
            (
                Frame(0x45, 1),
                lambda s: setattr(s, "observer", lambda _: (_ for _ in ()).throw(OSError("disk"))),
            ),
        ):
            session = Session(Wire([frame.encode()]))
            configure(session)
            with self.assertRaises(UncertainOutcome):
                session.poll()
            self.assertTrue(session.poisoned)

    def test_transport_and_capture_failures_never_retry(self):
        class Broken(Wire):
            def read(self, count):
                raise OSError("unplugged")

        session = Session(Broken())
        with self.assertRaises(UncertainOutcome):
            session.poll()
        for behavior in (lambda _: 0, lambda _: (_ for _ in ()).throw(OSError("write"))):
            wire = Wire()
            wire.write = behavior
            session = Session(wire)
            with self.assertRaises(UncertainOutcome):
                session.send(Frame(0x21, 1))
        session = Session(Wire(), trace=lambda *_: (_ for _ in ()).throw(OSError("capture")))
        with self.assertRaises(UncertainOutcome):
            session.send(Frame(0x21, 1))


if __name__ == "__main__":
    unittest.main()
