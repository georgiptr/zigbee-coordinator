"""TI MT framing and serialized transactions; no serial/Windows dependencies."""

from dataclasses import dataclass
from functools import reduce
from operator import xor
from time import monotonic


class ProtocolError(RuntimeError):
    pass


class UncertainOutcome(ProtocolError):
    """Do not repeat a device operation after this error without inspecting it."""


class Rejected(ProtocolError):
    def __init__(self, status, operation="ZDO operation"):
        self.status = status
        name = {0x84: "NOT_SUPPORTED", 0x8B: "NOT_PERMITTED"}.get(status, "device error")
        super().__init__(f"{operation}: 0x{status:02x} {name}")


@dataclass(frozen=True)
class Frame:
    cmd0: int
    cmd1: int
    data: bytes = b""

    def encode(self):
        if len(self.data) > 250:
            raise ProtocolError("MT payload exceeds 250 bytes")
        body = bytes([len(self.data), self.cmd0, self.cmd1]) + self.data
        return b"\xfe" + body + bytes([reduce(xor, body, 0)])


class Decoder:
    def __init__(self):
        self.buffer = bytearray()
        self.rejected = 0

    def feed(self, data):
        self.buffer.extend(data)
        frames = []
        while self.buffer:
            if self.buffer[0] != 0xFE:
                del self.buffer[0]
                continue
            if len(self.buffer) < 2:
                break
            size = self.buffer[1] + 5
            if size > 255:
                del self.buffer[0]
                self.rejected += 1
                continue
            if len(self.buffer) < size:
                break
            if reduce(xor, self.buffer[1:size], 0):
                del self.buffer[0]
                self.rejected += 1
                continue
            frames.append(Frame(self.buffer[2], self.buffer[3], bytes(self.buffer[4 : size - 1])))
            del self.buffer[:size]
        return frames


class Reader:
    def __init__(self, data):
        self.data = data

    def take(self, count):
        if count < 0 or len(self.data) < count:
            raise ProtocolError("truncated response")
        value, self.data = self.data[:count], self.data[count:]
        return value

    def u8(self):
        return self.take(1)[0]

    def u16(self):
        return int.from_bytes(self.take(2), "little")

    def ieee(self):
        return self.take(8)[::-1].hex()


def ieee_bytes(value):
    text = str(value).lower().removeprefix("0x").replace(":", "").replace("-", "")
    try:
        result = bytes.fromhex(text)
    except ValueError as error:
        raise ProtocolError("IEEE address must contain 16 hex digits") from error
    if len(text) != 16 or len(result) != 8:
        raise ProtocolError("IEEE address must contain 16 hex digits")
    return result[::-1]


def normalized_ieee(value):
    return ieee_bytes(value)[::-1].hex()


def short_bytes(value):
    if not isinstance(value, int) or not 0 <= value < 0xFFF8:
        raise ProtocolError("invalid unicast short address")
    return value.to_bytes(2, "little")


def success(status, operation="ZDO operation"):
    if status:
        raise Rejected(status, operation)


class Session:
    """One owner and one pending SREQ. No retries after uncertain outcomes."""

    def __init__(self, transport, *, trace=None, observer=None, clock=monotonic):
        self.transport = transport
        self.trace = trace or (lambda *_: None)
        self.observer = observer or (lambda *_: None)
        self.clock = clock
        self.decoder = Decoder()
        self.events = []
        self.sequence = 0
        self.poisoned = False

    def fail(self, message, error=None):
        self.poisoned = True
        raise UncertainOutcome(message) from error

    def poll(self):
        try:
            frames = self.decoder.feed(self.transport.read(256))
            for frame in frames:
                self.sequence += 1
                self.trace("rx", frame)
                if frame.cmd0 == 0x41 and frame.cmd1 == 0x80:
                    self.fail("unexpected dongle reset; inspect state before retrying")
                if len(self.events) >= 512:
                    self.fail("event queue overflow")
                self.events.append((self.sequence, frame))
                self.observer(frame)
        except UncertainOutcome:
            raise
        except Exception as error:
            self.fail(f"transport/capture read failed; outcome uncertain: {error}", error)

    def send(self, frame):
        if self.poisoned:
            raise UncertainOutcome("session stopped; reopen and inspect before retrying")
        packet = frame.encode()
        try:
            self.trace("tx", frame)
            if self.transport.write(packet) != len(packet):
                self.fail("partial serial write; outcome uncertain")
        except UncertainOutcome:
            raise
        except Exception as error:
            self.fail("serial/capture write failed; outcome uncertain", error)

    def wait(self, since, predicate, timeout=12):
        deadline = self.clock() + timeout
        while True:
            for index, (sequence, frame) in enumerate(self.events):
                if sequence > since and predicate(frame):
                    self.events.pop(index)
                    return frame
            if self.clock() >= deadline:
                self.fail("response timeout; outcome uncertain; no automatic retry")
            self.poll()

    def request(self, subsystem, command, data=b"", timeout=5):
        since = self.sequence
        self.send(Frame(0x20 | subsystem, command, data))
        frame = self.wait(
            since,
            lambda f: (f.cmd0, f.cmd1) in ((0x60 | subsystem, command), (0x60, 0)),
            timeout,
        )
        if frame.cmd0 == 0x60:
            raise ProtocolError(f"MT command rejected: {frame.data.hex()}")
        return frame.data

    def status(self, subsystem, command, data=b""):
        response = Reader(self.request(subsystem, command, data))
        success(response.u8(), "radio acceptance")

    def discard_events(self):
        self.events.clear()
