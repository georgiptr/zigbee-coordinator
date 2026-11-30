"""JSON-line console interface for an agent; no background service."""

import argparse
import json
import queue
import shlex
import sys
import threading
import time
import tomllib
from pathlib import Path

from .io import Runtime, detect_dongle, ports
from .protocol import ProtocolError, UncertainOutcome
from .state import write_json

ROOT = Path(__file__).resolve().parent.parent
HELP = "info | devices | start | pair ROUTER [1..120] | close | interview ALIAS_OR_IEEE | neighbors DEVICE | bindings DEVICE | bind BUTTON TARGET | unbind BUTTON TARGET | remap BUTTON OLD NEW | verify BUTTON TARGET | power DEVICE on|off | listen SECONDS | quit"


def emit(kind, value):
    print(json.dumps({"event": kind, "value": value}), flush=True)


def execute(runtime, args):
    radio = runtime.radio
    match args:
        case ["help"]:
            return HELP
        case ["quit"]:
            return {"closed": True}
        case ["info"]:
            result = radio.info()
            runtime.save_info(result)
            return result
        case ["devices"]:
            return {"catalog": runtime.catalog.data, "observations": runtime.registry.data}
        case ["start"]:
            network = radio.start()
            runtime.registry.network(network)
            write_json(runtime.registry_path, runtime.registry.data)
            return network
        case ["pair", router] | ["pair", router, _]:
            return radio.pair(router, int(args[2]) if len(args) == 3 else 120)
        case ["close"]:
            radio.close_pairing()
            return {"pairing_closed": True}
        case ["interview", name]:
            result = radio.interview(name)
            runtime.registry.observe(result["ieee"], result["short_address"])
            runtime.registry.data["devices"][result["ieee"]]["interview"] = result
            write_json(runtime.registry_path, runtime.registry.data)
            return result
        case ["neighbors" | "bindings" as kind, name]:
            return radio.table(name, kind)
        case ["bind" | "unbind" as action, source, destination]:
            return radio.change_binding(source, destination, remove=action == "unbind")
        case ["remap", source, old, new]:
            return radio.remap(source, old, new)
        case ["verify", source, destination]:
            return radio.verify(source, destination)
        case ["power", name, "on" | "off" as state]:
            return radio.power(name, state)
        case ["listen", seconds]:
            seconds = int(seconds)
            if not 0 <= seconds <= 120:
                raise ProtocolError("listen duration must be 0..120 seconds")
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                runtime.session.poll()
                runtime.session.discard_events()
            return {"listened_seconds": seconds}
        case ["simulate-join", name] if not runtime.live:
            runtime.transport.announce(name)
            runtime.session.poll()
            return {"synthetic_join": name}
        case _:
            raise ProtocolError("unknown command or arguments; use help")


def shell(runtime, input_stream, *, batch=False):
    if batch:
        for line in input_stream:
            args = shlex.split(line)
            if not args:
                continue
            result = execute(runtime, args)
            emit(args[0], result)
            runtime.session.discard_events()
            if args == ["quit"]:
                break
        return
    commands = queue.Queue(maxsize=32)

    def read_input():
        for line in input_stream:
            commands.put(line)
        commands.put(None)

    threading.Thread(target=read_input, daemon=True).start()
    while True:
        runtime.session.poll()
        runtime.session.discard_events()
        try:
            line = commands.get_nowait()
        except queue.Empty:
            continue
        if line is None:
            break
        try:
            args = shlex.split(line)
            if not args:
                continue
            emit(args[0], execute(runtime, args))
        except UncertainOutcome:
            raise
        except (ProtocolError, ValueError) as error:
            emit("error", str(error))
            continue
        if args == ["quit"]:
            break


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Guided Zigbee maintenance; synthetic development by default."
    )
    version = tomllib.loads((ROOT / "pyproject.toml").read_text(encoding="utf-8"))["project"][
        "version"
    ]
    parser.add_argument("--version", action="version", version=f"Zigbee Configurator {version}")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--development", action="store_true", help="synthetic dongle and isolated data (default)"
    )
    mode.add_argument(
        "--live", action="store_true", help="use hardware (detect probes matching USB candidates)"
    )
    mode.add_argument(
        "--remote", action="store_true", help="use Coordinator over TCP (remote.json)"
    )
    parser.add_argument(
        "--apply", action="store_true", help="allow explicitly requested live configuration writes"
    )
    parser.add_argument("--port", help="explicit Windows COM port for live sessions")
    parser.add_argument(
        "--data-dir", type=Path, help="override portable data folder; development adds .development"
    )
    parser.add_argument("command", nargs="*", help=HELP + " | detect | ports | shell | batch")
    args = parser.parse_args(argv)
    if not args.command:
        parser.print_help()
        return 0
    if args.remote and (args.port or args.command == ["ports"]):
        parser.error("--remote uses a fixed TCP port; use --live ports for local USB devices")
    if args.remote and args.command == ["detect"] and args.apply:
        parser.error("remote detect is read-only; omit --apply")
    if args.command == ["detect"] and (args.port or args.apply):
        parser.error("detect discovers ports and only reads identity; omit --port and --apply")
    if args.live and args.command not in (["ports"], ["detect"]) and not args.port:
        parser.error("--live requires --port; identify the dongle with --live detect")
    try:
        if args.command == ["detect"] and not args.remote:
            result = detect_dongle(ROOT, live=args.live, data_dir=args.data_dir)
            emit("detect", result)
            return 0 if result["status"] in ("connected", "not_detected") else 1
        if args.command == ["ports"]:
            emit("ports", ports() if args.live else [{"port": "SIMULATED", "mode": "development"}])
            return 0
        with Runtime(
            ROOT,
            live=args.live,
            apply=args.apply,
            port=args.port,
            remote=args.remote,
            data_dir=args.data_dir,
            emit=emit,
        ) as runtime:
            emit(
                "mode",
                "REMOTE"
                if args.remote
                else "LIVE"
                if args.live
                else "DEVELOPMENT — synthetic devices",
            )
            if args.command == ["detect"]:
                observed = runtime.radio.info()["network"]
                runtime.catalog.check_network(observed, active=True)
                emit(
                    "detect",
                    {
                        "mode": "REMOTE",
                        "status": "connected",
                        "connected": True,
                        "network": observed,
                    },
                )
                return 0
            emit("info", execute(runtime, ["info"]))
            if args.command[0] in ("shell", "batch") and len(args.command) == 1:
                shell(runtime, sys.stdin, batch=args.command[0] == "batch")
            else:
                emit(args.command[0], execute(runtime, args.command))
                if args.command[0] == "pair":
                    execute(
                        runtime, ["listen", args.command[2] if len(args.command) == 3 else "120"]
                    )
        return 0
    except (ProtocolError, OSError, ValueError, KeyError) as error:
        emit("error", str(error))
        return 1
    except KeyboardInterrupt:
        emit("interrupted", "session closed; inspect any unconfirmed device operation")
        return 130
