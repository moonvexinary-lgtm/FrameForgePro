#!/usr/bin/env python3
"""FrameForge Pro MODNet matting worker, protocol 1.

Runs MODNet (Apache-2.0, https://github.com/ZHKKKe/MODNet) as an ONNX graph
on ONNX Runtime's CPU execution provider, one frame at a time, and writes a
soft alpha matte per frame. It speaks the same JSON-lines protocol as
``xmem_worker.py`` (``hello``/``ready``, ``propagate``, ``cancel``,
``shutdown``) so the editor's job runner drives it unchanged.

What it never does:

* it never downloads anything: the editor's model store supplies the ONNX file
  and its published SHA-256, which this worker checks before loading;
* it never installs a package: ``onnxruntime``, ``numpy`` and ``Pillow`` must
  already be in the Python the user pointed FrameForge at, and their absence is
  reported as an error, not worked around;
* it never fabricates a matte, a timing or a memory figure;
* it never uses a GPU provider: DirectML stays unclaimed until a measured probe.

MODNet is trimap-free portrait matting: it ignores ``initial_mask`` and
``direction`` (every frame is matted on its own; a backward run only reverses
the order frames are reported in). It was trained on portraits, so nothing is
promised for other subjects.

Only protocol messages go to stdout; library chatter is redirected to stderr.
Windows: stdin is polled with ``PeekNamedPipe`` between frames, as in
``xmem_worker.py``.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import importlib.metadata
import importlib.util
import json
import os
import sys
import time
from pathlib import Path

PROTOCOL = 1
# The short side MODNet's reference ONNX demo scales to.
REF_SIZE = 512
CANCEL_REQUESTED = False
PENDING: list[dict] = []
_SESSIONS: dict[tuple[str, str], object] = {}
PROTOCOL_OUT = sys.stdout


def emit(event: dict) -> None:
    PROTOCOL_OUT.write(json.dumps(event, separators=(",", ":")) + "\n")
    PROTOCOL_OUT.flush()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def inference_size(width: int, height: int) -> tuple[int, int]:
    """The (width, height) a frame is resized to before inference.

    The rule of MODNet's reference ONNX demo: a frame wholly smaller or wholly
    larger than 512 is scaled so its short side is 512; then each side is
    rounded down to a multiple of 32, which the network's strides need.
    """
    if max(width, height) < REF_SIZE or min(width, height) > REF_SIZE:
        if width >= height:
            rh = REF_SIZE
            rw = int(width / height * REF_SIZE)
        else:
            rw = REF_SIZE
            rh = int(height / width * REF_SIZE)
    else:
        rw, rh = width, height
    return max(32, rw - rw % 32), max(32, rh - rh % 32)


def runtime_version() -> str:
    """The installed onnxruntime version, without importing it."""
    if importlib.util.find_spec("onnxruntime") is None:
        return "missing"
    try:
        return importlib.metadata.version("onnxruntime")
    except importlib.metadata.PackageNotFoundError:
        return "unknown"


def missing_packages() -> list[str]:
    needed = [("onnxruntime", "onnxruntime"), ("numpy", "numpy"), ("PIL", "Pillow")]
    return [name for module, name in needed if importlib.util.find_spec(module) is None]


def resident_mb() -> float | None:
    """This process's resident set in MiB, or None when the platform will not say."""
    try:
        if sys.platform == "win32":
            import ctypes
            from ctypes import wintypes

            class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
                _fields_ = [
                    ("cb", wintypes.DWORD),
                    ("PageFaultCount", wintypes.DWORD),
                    ("PeakWorkingSetSize", ctypes.c_size_t),
                    ("WorkingSetSize", ctypes.c_size_t),
                    ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                    ("PagefileUsage", ctypes.c_size_t),
                    ("PeakPagefileUsage", ctypes.c_size_t),
                ]

            counters = PROCESS_MEMORY_COUNTERS()
            counters.cb = ctypes.sizeof(counters)
            kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
            get_current = kernel32.GetCurrentProcess
            get_current.restype = wintypes.HANDLE
            psapi = ctypes.WinDLL("psapi", use_last_error=True)
            # GetCurrentProcess is the pseudo handle -1: without argtypes ctypes
            # cannot pass it back and every figure would silently be None.
            psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(PROCESS_MEMORY_COUNTERS), wintypes.DWORD]
            psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
            if psapi.GetProcessMemoryInfo(get_current(), ctypes.byref(counters), ctypes.sizeof(counters)):
                return counters.WorkingSetSize / (1024 * 1024)
            return None
        status = Path("/proc/self/status")
        if status.exists():
            for line in status.read_text().splitlines():
                if line.startswith("VmRSS:"):
                    return int(line.split()[1]) / 1024
        return None
    except Exception:  # best effort: a memory probe must never kill a job
        return None


def stdin_available() -> bool:
    """True when at least one byte can be read without blocking."""
    if os.name == "nt":
        import ctypes
        import msvcrt

        try:
            handle = msvcrt.get_osfhandle(sys.stdin.fileno())
        except OSError:
            return False
        available = ctypes.c_ulong(0)
        ok = ctypes.windll.kernel32.PeekNamedPipe(handle, None, 0, None, ctypes.byref(available), None)
        return bool(ok) and available.value > 0
    import select

    return bool(select.select([sys.stdin], [], [], 0)[0])


def parse_line(line: str) -> dict | None:
    line = line.strip()
    if not line:
        return None
    try:
        message = json.loads(line)
    except json.JSONDecodeError as error:
        return {"command": "__bad__", "message": str(error)}
    if not isinstance(message, dict):
        return {"command": "__bad__", "message": "command is not an object"}
    return message


def poll_cancel() -> bool:
    """Consume queued commands between frames; True when the job must stop."""
    global CANCEL_REQUESTED
    while stdin_available():
        line = sys.stdin.readline()
        if not line:
            CANCEL_REQUESTED = True
            break
        message = parse_line(line)
        if message is None:
            continue
        if message.get("command") == "cancel":
            CANCEL_REQUESTED = True
        else:
            if message.get("command") == "shutdown":
                CANCEL_REQUESTED = True
            PENDING.append(message)
    return CANCEL_REQUESTED


def next_message() -> dict | None:
    """Block for the next command while idle; None when stdin closes."""
    while True:
        if PENDING:
            return PENDING.pop(0)
        line = sys.stdin.readline()
        if not line:
            return None
        message = parse_line(line)
        if message is not None:
            return message


def frame_index(path: Path) -> int | None:
    stem = path.stem
    if not stem.startswith("frame_"):
        return None
    try:
        return int(stem[len("frame_") :])
    except ValueError:
        return None


def session_for(model_path: Path, model_sha: str):
    key = (str(model_path), model_sha)
    cached = _SESSIONS.get(key)
    if cached is not None:
        return cached
    with contextlib.redirect_stdout(sys.stderr):
        import onnxruntime as ort

        options = ort.SessionOptions()
        session = ort.InferenceSession(str(model_path), sess_options=options, providers=["CPUExecutionProvider"])
    _SESSIONS[key] = session
    return session


def matte_frame(session, path: Path, width: int, height: int):
    """One frame's alpha matte at the working size, as uint8."""
    import numpy as np
    from PIL import Image

    with Image.open(path) as image:
        rgb = image.convert("RGB")
        if rgb.size != (width, height):
            raise ValueError(f"{path.name} is {rgb.size[0]}x{rgb.size[1]}, expected {width}x{height}")
        rw, rh = inference_size(width, height)
        scaled = rgb.resize((rw, rh), Image.Resampling.BILINEAR)
    # (x - 127.5) / 127.5, NCHW float32: the export's preprocessing.
    array = (np.asarray(scaled, dtype=np.float32) - 127.5) / 127.5
    tensor = array.transpose(2, 0, 1)[np.newaxis, ...]
    name = session.get_inputs()[0].name
    output = session.run(None, {name: tensor})[0]
    matte = np.asarray(output, dtype=np.float32).reshape(output.shape[-2], output.shape[-1])
    resized = Image.fromarray(matte, mode="F").resize((width, height), Image.Resampling.BILINEAR)
    alpha = np.clip(np.asarray(resized, dtype=np.float32), 0.0, 1.0)
    return (alpha * 255.0 + 0.5).astype(np.uint8)


def propagate(message: dict) -> None:
    frames_dir = Path(message["frames_dir"])
    output_dir = Path(message["output_dir"])
    width = int(message["width"])
    height = int(message["height"])
    first = int(message["first_frame"])
    last = int(message["last_frame"])
    direction = message.get("direction", "forward")
    model_path = Path(message["model"])
    model_sha = str(message.get("model_sha256", "")).strip().lower()

    if direction not in ("forward", "backward"):
        raise ValueError(f"unknown direction {direction!r}")
    if width <= 0 or height <= 0:
        raise ValueError("width and height must be positive")
    if last < first:
        raise ValueError("last_frame is before first_frame")
    if not model_path.is_file():
        raise ValueError(f"model file not found: {model_path}")
    if len(model_sha) != 64:
        raise ValueError("no model SHA-256 was given; the editor passes the digest it verified")
    found = sha256_file(model_path)
    if found != model_sha:
        raise ValueError(f"the model's SHA-256 is {found}, not the expected {model_sha}; refusing to load it")
    missing = missing_packages()
    if missing:
        raise RuntimeError(
            "MODNet needs onnxruntime, numpy and Pillow in this Python; missing: "
            + ", ".join(missing)
            + ". Install them into the Python FrameForge uses (for example: python -m pip install onnxruntime numpy pillow); "
            "FrameForge installs nothing itself."
        )

    by_index: dict[int, Path] = {}
    for path in sorted(frames_dir.glob("frame_*.png")):
        index = frame_index(path)
        if index is not None:
            by_index[index] = path
    order = list(range(first, last + 1))
    if direction == "backward":
        order.reverse()
    absent = [index for index in order if index not in by_index]
    if absent:
        raise ValueError(f"missing exported frame(s): {absent[:8]}")

    session = session_for(model_path, model_sha)
    output_dir.mkdir(parents=True, exist_ok=True)

    from PIL import Image

    total = len(order)
    started = time.perf_counter()
    written = 0
    with contextlib.redirect_stdout(sys.stderr):
        for index in order:
            if poll_cancel():
                emit({"event": "cancelled"})
                return
            alpha = matte_frame(session, by_index[index], width, height)
            Image.fromarray(alpha, mode="L").save(output_dir / f"frame_{index:08d}.png")
            written += 1
            elapsed = time.perf_counter() - started
            emit(
                {
                    "event": "progress",
                    "frame": index,
                    "total": total,
                    "elapsed": round(elapsed, 4),
                    "fps": round(written / elapsed, 4) if elapsed > 0 else 0.0,
                    "rss_mb": resident_mb(),
                }
            )
    emit({"event": "done", "frames": written, "elapsed": round(time.perf_counter() - started, 4)})


def main() -> int:
    global CANCEL_REQUESTED
    parser = argparse.ArgumentParser(description=__doc__)
    # The launch plan names the catalogue model and the stored file; the
    # propagate message carries the same path, so these are informational.
    parser.add_argument("--model", default="modnet", help="catalogue id the editor planned (informational)")
    parser.add_argument("--weights", default="", help="the stored ONNX file (informational)")
    parser.parse_args()

    while True:
        message = next_message()
        if message is None:
            return 0
        command = message.get("command")
        if command == "hello":
            emit(
                {
                    "event": "ready",
                    "protocol": PROTOCOL,
                    "backend": f"modnet:onnxruntime-{runtime_version()}:cpu",
                    "torch": "none",
                    "xmem": "none",
                }
            )
        elif command == "propagate":
            CANCEL_REQUESTED = False
            try:
                propagate(message)
            except Exception as error:  # keep the worker alive so the host can report it
                emit({"event": "error", "message": f"{type(error).__name__}: {error}"})
                import traceback

                traceback.print_exc(file=sys.stderr)
        elif command == "cancel":
            CANCEL_REQUESTED = False
            emit({"event": "cancelled"})
        elif command == "shutdown":
            return 0
        elif command == "__bad__":
            emit({"event": "error", "message": f"invalid command: {message.get('message')}"})
        else:
            emit({"event": "error", "message": f"unknown command {command!r}"})


if __name__ == "__main__":
    raise SystemExit(main())
