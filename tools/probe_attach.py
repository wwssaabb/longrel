"""跨机测 attach / 取帧 / 坐标注入（对 .38）。"""
import json
import socket
import struct
import sys
import time

HOST = "192.168.0.38"
OUT = "F:/workspace/default-workspace/workbuddy-space/remote-desktop-kvm/out/frames/"


def recvn(s, n):
    buf = b""
    while len(buf) < n:
        d = s.recv(n - len(buf))
        if not d:
            raise EOFError("peer closed")
        buf += d
    return buf


def read_frame(r):
    h = recvn(r, 36)
    magic, wid, seq, cw, ch, dpi, plen = struct.unpack(">I Q Q I I I I", h)
    return (magic, wid, seq, cw, ch, dpi), recvn(r, plen)


def send(c, obj):
    c.sendall((json.dumps(obj) + "\n").encode())


def main():
    r = socket.create_connection((HOST, 38119), 5)
    r.settimeout(20)
    c = socket.create_connection((HOST, 38117), 5)
    c.settimeout(10)

    send(c, {"type": "app_list", "seq": 1})
    buf = b""
    tgt = None
    while tgt is None:
        buf += c.recv(262144)
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            if not line.strip():
                continue
            m = json.loads(line.decode("utf-8", "replace"))
            if m.get("type") == "app_windows" and m["windows"]:
                tgt = max(m["windows"], key=lambda w: w["rect"]["w"] * w["rect"]["h"])
    wid = tgt["id"]
    R = tgt["rect"]
    print(f"窗口: {tgt['title'][:26]} id={wid} rect=({R['x']},{R['y']}) {R['w']}x{R['h']}")

    send(c, {"type": "app_detach", "window_id": wid, "seq": 2})
    time.sleep(0.6)
    send(c, {"type": "app_attach", "window_id": wid, "seq": 3})
    head, _ = read_frame(r)
    print(f"首帧: {head[3]}x{head[4]} dpi={head[5]}")

    nx, ny = 0.10, 0.22
    ax = R["x"] + nx * R["w"]
    ay = R["y"] + ny * R["h"]
    print(f"注入点 归一化({nx},{ny}) -> 绝对坐标({ax:.0f},{ay:.0f})")

    send(c, {"type": "app_input", "window_id": wid, "nx": nx, "ny": ny, "buttons": 0, "keys": [], "seq": 4})
    time.sleep(0.3)
    send(c, {"type": "app_input", "window_id": wid, "nx": nx, "ny": ny, "buttons": 1, "keys": [], "seq": 5})
    time.sleep(0.2)
    send(c, {"type": "app_input", "window_id": wid, "nx": nx, "ny": ny, "buttons": 0, "keys": [], "seq": 6})

    deadline = time.time() + 15
    got = 0
    while time.time() < deadline and got < 2:
        try:
            head, pay = read_frame(r)
        except Exception as e:
            print("取帧结束:", e)
            break
        got += 1
        path = OUT + f"f38-click-{got}.jpg"
        with open(path, "wb") as f:
            f.write(pay)
        print(f"帧{got}: {head[3]}x{head[4]} payload={len(pay)} -> {path}")

    c.close()
    r.close()


if __name__ == "__main__":
    sys.exit(main())
