import tempfile
from pathlib import Path


def temporary_directory():
    root = Path(__file__).resolve().parent.parent / ".cache" / "test-tmp"
    root.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(dir=root)
