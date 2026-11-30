"""Identify the saved coordinator, never a port name or a generic USB adapter."""

from .protocol import ProtocolError, normalized_ieee


def detect(catalog, available, identify):
    """Filter USB candidates before calling the supplied read-only identity probe."""
    usb = catalog.get("coordinator_usb")
    if not isinstance(usb, dict) or any(
        type(usb.get(key)) is not int or not 0 <= usb[key] <= 0xFFFF for key in ("vid", "pid")
    ):
        raise ProtocolError("devices.json needs coordinator_usb with integer vid and pid")
    expected = normalized_ieee(catalog["network"]["coordinator_ieee"])
    candidates, other_ports = [], []
    for port in available:
        if any(port.get(key) != usb[key] for key in ("vid", "pid")):
            other_ports.append(dict(port))
            continue
        result = dict(port)
        try:
            observed = normalized_ieee(identify(port["port"]))
            result.update(
                status="confirmed" if observed == expected else "different_device",
                coordinator_ieee=observed,
            )
        except (OSError, ProtocolError) as error:
            # Busy, unplugged, timed out, or invalid replies cannot establish absence.
            result.update(status="unverified", error=str(error))
        candidates.append(result)
    confirmed = [item["port"] for item in candidates if item["status"] == "confirmed"]
    if confirmed:
        status = "connected" if len(confirmed) == 1 else "ambiguous"
        connected = True
    elif any(item["status"] == "unverified" for item in candidates):
        status, connected = "unverified", None
    else:
        status, connected = "not_detected", False
    return {
        "status": status,
        "connected": connected,
        "port": confirmed[0] if len(confirmed) == 1 else None,
        "expected_coordinator_ieee": expected,
        "usb_filter": usb,
        "candidates": candidates,
        "other_ports": other_ports,
    }
