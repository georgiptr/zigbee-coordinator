"""Agent entry point; real devices require --live and writes also require --apply."""

from zigbee_tools.cli import main

if __name__ == "__main__":
    raise SystemExit(main())
