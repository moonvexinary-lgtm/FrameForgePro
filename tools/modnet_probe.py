#!/usr/bin/env python3
"""Local MODNet probe: drive the real ``modnet_worker.py`` over protocol 1.

Task 2, step M5. Measures what can honestly be measured on this machine and
nothing else: that ONNX Runtime's CPU provider runs the published MODNet graph
end to end, the worker's throughput (first frame, which includes building the
session, and steady state), its peak resident memory as it reports it, and that
every output is a soft 8-bit matte at the working size.

It does **not** measure matte quality. The frames are synthetic (a lit
background with a head-and-shoulders silhouette drawn in skin and cloth
colours), not a portrait with a ground-truth alpha, so there is nothing true to
score against; the alpha statistics it prints describe the output, they are not
an accuracy figure. Not run in CI: CI has neither ONNX Runtime nor the weights.

    python tools/modnet_probe.py --weights <store>/07c308cf0fc7e6e8/model.onnx \\
        --sha256 07c308cf... --width 480 --height 270 --frames 30
"""

from __future__ import annotations

import argparse
import json
import platform
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def synthetic_frames(directory: Path, count: int, width: int, height: int) -> None:
    """A moving head-and-shoulders silhouette over a lit gradient."""
    import numpy as np
    from PIL import Image, ImageDraw

    ys, xs = np.mgrid[0:height, 0:width].astype(np.float32)
    for index in range(count):
        background = np.stack(
            [60 + 80 * xs / width, 90 + 60 * ys / height, 140 - 50 * xs / width],
            axis=-1,
        ).clip(0, 255).astype(np.uint8)
        image = Image.fromarray(background, mode="RGB")
        draw = ImageDraw.Draw(image)
        shift = int(width * 0.1 * np.sin(index / max(count - 1, 1) * np.pi))
        cx = width // 2 + shift
        head = height * 0.16
        draw.ellipse([cx - head * 0.8, height * 0.18, cx + head * 0.8, height * 0.18 + head * 2.1], fill=(214, 170, 140))
        draw.rectangle([cx - head * 0.35, height * 0.18 + head * 2.0, cx + head * 0.35, height * 0.18 + head * 2.5], fill=(200, 158, 130))
        draw.ellipse([cx - head * 2.4, height * 0.18 + head * 2.3, cx + head * 2.4, height * 1.4], fill=(40, 60, 110))
        image.save(directory / f"frame_{index:08d}.png")


def run(args: argparse.Namespace) -> dict:
    import numpy as np
    from PIL import Image

    work = Path(tempfile.mkdtemp(prefix="frameforge-modnet-probe-"))
    frames = work / "frames"
    masks = work / "masks"
    frames.mkdir()
    synthetic_frames(frames, args.frames, args.width, args.height)

    worker = subprocess.Popen(
        [args.python, "-u", str(args.worker), "--model", "modnet", "--weights", str(args.weights)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )

    def send(message: dict) -> None:
        assert worker.stdin is not None
        worker.stdin.write(json.dumps(message) + "\n")
        worker.stdin.flush()

    def receive() -> dict:
        assert worker.stdout is not None
        line = worker.stdout.readline()
        if not line:
            raise RuntimeError("the worker closed: " + (worker.stderr.read() if worker.stderr else ""))
        return json.loads(line)

    send({"command": "hello", "protocol": 1})
    ready = receive()
    started = time.perf_counter()
    send(
        {
            "command": "propagate",
            "frames_dir": str(frames),
            "first_frame": 0,
            "last_frame": args.frames - 1,
            "initial_mask": "none",
            "output_dir": str(masks),
            "width": args.width,
            "height": args.height,
            "model": str(args.weights),
            "model_sha256": args.sha256,
            "direction": "forward",
        }
    )
    arrivals: list[float] = []
    rss: list[float] = []
    while True:
        event = receive()
        if event["event"] == "progress":
            arrivals.append(time.perf_counter() - started)
            if event.get("rss_mb") is not None:
                rss.append(float(event["rss_mb"]))
        elif event["event"] == "done":
            break
        else:
            send({"command": "shutdown"})
            raise RuntimeError(f"worker reported {event}")
    wall = time.perf_counter() - started
    send({"command": "shutdown"})
    worker.wait(timeout=30)

    soft_frames = 0
    means = []
    for index in range(args.frames):
        with Image.open(masks / f"frame_{index:08d}.png") as matte:
            if matte.mode != "L" or matte.size != (args.width, args.height):
                raise RuntimeError(f"frame {index}: {matte.mode} {matte.size}, not an 8-bit {args.width}x{args.height} matte")
            alpha = np.asarray(matte)
        partial = int(((alpha > 0) & (alpha < 255)).sum())
        soft_frames += partial > 0
        means.append(float(alpha.mean()) / 255.0)

    first = arrivals[0] if arrivals else None
    steady = None
    if len(arrivals) > 1:
        steady = (len(arrivals) - 1) / (arrivals[-1] - arrivals[0])
    return {
        "label": "local probe, not CI",
        "machine": platform.processor() or platform.machine(),
        "python": platform.python_version(),
        "worker_backend": ready.get("backend"),
        "working_size": f"{args.width}x{args.height}",
        "frames": args.frames,
        "first_frame_s": round(first, 3) if first is not None else None,
        "steady_fps": round(steady, 3) if steady is not None else None,
        "overall_fps": round(args.frames / wall, 3),
        "wall_s": round(wall, 3),
        "peak_rss_mb": round(max(rss), 1) if rss else None,
        "frames_with_soft_edges": soft_frames,
        "mean_alpha": round(sum(means) / len(means), 4),
        "quality": "not measured: synthetic frames have no ground-truth alpha",
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--weights", type=Path, required=True)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--worker", type=Path, default=Path(__file__).with_name("modnet_worker.py"))
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--width", type=int, default=480)
    parser.add_argument("--height", type=int, default=270)
    parser.add_argument("--frames", type=int, default=30)
    parser.add_argument("--out", type=Path, help="also write the result as JSON here")
    args = parser.parse_args()
    result = run(args)
    text = json.dumps(result, indent=2)
    print(text)
    if args.out:
        args.out.write_text(text + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
