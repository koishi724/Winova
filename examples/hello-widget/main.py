"""Zero-dependency Winova extension example (Python 3.8+ stdlib only).

Demonstrates Winova Extension ABI v1 Batch 1 capabilities:
- `widget` surface: draws premultiplied BGRA8 frames into Named Shared Memory
- `island` surface: calls `island.push` broker to pop Winova's Dynamic Island
- `command` surface: appears in `Win + S` Smart Search and handles `command`
- `storage.kv` broker: persists click count in `%LOCALAPPDATA%\\Winova\\ext-data\\`
"""
import json
import math
import mmap
import os
import struct
from typing import Optional


def write_frame(pipe, obj: dict) -> None:
    data = json.dumps(obj, ensure_ascii=False).encode("utf-8")
    pipe.write(struct.pack("<I", len(data)) + data)
    pipe.flush()


def read_frame(pipe) -> Optional[dict]:
    hdr = pipe.read(4)
    if not hdr or len(hdr) < 4:
        return None
    (size,) = struct.unpack("<I", hdr)
    body = pipe.read(size)
    if len(body) < size:
        return None
    return json.loads(body.decode("utf-8"))


def render_card(shm: mmap.mmap, w: int, h: int, clicks: int, tick: int) -> None:
    buf = bytearray(w * h * 4)
    cx, cy = w * 0.5, h * 0.46
    pulse = 0.5 + 0.5 * math.sin(tick * 0.6)
    ring_r = min(w, h) * (0.24 + 0.04 * pulse)
    hue_shift = (clicks * 47) % 160
    ar = min(255, 0 + hue_shift)
    ag = max(120, 184 - (hue_shift // 3))
    ab = 217

    for y in range(h):
        ny = y / max(1, h - 1)
        bg_r = int(11 + 8 * ny)
        bg_g = int(21 + 17 * ny)
        bg_b = int(24 + 21 * ny)
        row_off = y * w * 4
        for x in range(w):
            dx, dy = x - cx, y - cy
            dist = math.hypot(dx, dy)
            r, g, b = bg_r, bg_g, bg_b
            if abs(dist - ring_r) < 3.5:
                r, g, b = ar, ag, ab
            elif h - 24 <= y <= h - 14 and 18 <= x <= 18 + int((w - 36) * ((clicks % 10 + 1) / 10.0)):
                r, g, b = ar, ag, ab
            elif h - 24 <= y <= h - 14 and 18 <= x <= w - 18:
                r, g, b = 34, 52, 60
            idx = row_off + x * 4
            buf[idx] = b
            buf[idx + 1] = g
            buf[idx + 2] = r
            buf[idx + 3] = 255

    shm.seek(0)
    shm.write(b"WEXT" + struct.pack("<III", 1, w, h))
    shm.write(buf)


def main() -> None:
    pipe_path = os.environ["WINOVA_EXT_PIPE"]
    with open(pipe_path, "r+b", buffering=0) as pipe:
        init = read_frame(pipe)
        if not init or init.get("method") != "init":
            return

        surf = init["surfaces"][0]
        surf_id = surf["id"]
        pw, ph = int(surf["pixel_w"]), int(surf["pixel_h"])
        shm = mmap.mmap(-1, 16 + pw * ph * 4, tagname=surf["shm_name"])

        write_frame(
            pipe,
            {
                "method": "ready",
                "surfaces": [{"id": surf_id, "w": surf["w"], "h": surf["h"], "interval_ms": 1000}],
            },
        )
        write_frame(pipe, {"method": "log", "level": "info", "msg": f"started {pw}x{ph}"})

        req_id = 1
        clicks = 0
        tick = 0
        seq = 0

        # Restore persisted click counter from storage.kv
        write_frame(pipe, {"method": "request", "id": req_id, "req": "storage.kv", "params": {"op": "get", "key": "clicks"}})
        req_id += 1

        render_card(shm, pw, ph, clicks, tick)
        seq += 1
        write_frame(pipe, {"method": "frame", "surface": surf_id, "seq": seq})

        while True:
            msg = read_frame(pipe)
            if not msg:
                break
            method = msg.get("method")
            if method == "shutdown":
                break
            elif method == "response" and msg.get("id") == 1 and msg.get("ok"):
                val = msg.get("result", {}).get("value")
                if isinstance(val, int):
                    clicks = val
            elif method == "tick":
                tick += 1
                write_frame(pipe, {"method": "pong", "now_ms": msg.get("now_ms", 0)})
                render_card(shm, pw, ph, clicks, tick)
                seq += 1
                write_frame(pipe, {"method": "frame", "surface": surf_id, "seq": seq})
            elif method in ("input", "command", "hotkey"):
                clicks += 1
                render_card(shm, pw, ph, clicks, tick)
                seq += 1
                write_frame(pipe, {"method": "frame", "surface": surf_id, "seq": seq})
                write_frame(pipe, {"method": "request", "id": req_id, "req": "storage.kv", "params": {"op": "set", "key": "clicks", "value": clicks}})
                req_id += 1
                write_frame(
                    pipe,
                    {
                        "method": "request",
                        "id": req_id,
                        "req": "island.push",
                        "params": {
                            "kind": "toast",
                            "title": "Hello Winova",
                            "subtitle": f"来自独立扩展进程的问候（第 {clicks} 次）",
                            "duration_ms": 2400,
                        },
                    },
                )
                req_id += 1

        shm.close()


if __name__ == "__main__":
    main()
