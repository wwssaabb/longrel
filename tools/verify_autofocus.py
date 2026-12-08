"""本地验证：不显式发 app_focus，注入是否也能生效（自动聚焦修复）。"""
import json
import socket
import struct
import subprocess
import time
import os

ROOT = "F:/workspace/default-workspace/workbuddy-space/remote-desktop-kvm"
EXE = ROOT + "/out/release/kvm-bridge.exe"
CTRL = 38921
RENDER = 38119


def recvn(s, n):
    b = b""
    while len(b) < n:
        d = s.recv(n - len(b))
        if not d:
            raise EOFError("closed")
        b += d
    return b


def read_frame(r):
    h = recvn(r, 36)
    magic, wid, seq, cw, ch, dpi, plen = struct.unpack(">I Q Q I I I I", h)
    return (cw, ch, dpi), recvn(r, plen)


def send(c, o):
    c.sendall((json.dumps(o) + "\n").encode())


proc = subprocess.Popen(
    [EXE, "--control-bind", f"0.0.0.0:{CTRL}"],
    cwd=os.path.dirname(EXE),
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
time.sleep(3)
try:
    r = socket.create_connection(("127.0.0.1", RENDER), 5)
    r.settimeout(20)
    c = socket.create_connection(("127.0.0.1", CTRL), 5)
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
            if m.get("type") == "app_windows" and m.get("windows"):
                tgt = max(m["windows"], key=lambda w: w["rect"]["w"] * w["rect"]["h"])
    wid = tgt["id"]
    print("窗口:", tgt["title"][:26], "id=", wid)

    send(c, {"type": "app_detach", "window_id": wid, "seq": 2})
    time.sleep(0.4)
    send(c, {"type": "app_attach", "window_id": wid, "seq": 3})
    _, before = read_frame(r)

    # 关键：不发送 app_focus，直接注入点击
    send(c, {"type": "app_input", "window_id": wid, "nx": 0.5, "ny": 0.5, "buttons": 0, "keys": [], "seq": 4})
    time.sleep(0.3)
    send(c, {"type": "app_input", "window_id": wid, "nx": 0.5, "ny": 0.5, "buttons": 1, "keys": [], "seq": 5})
    time.sleep(0.25)
    send(c, {"type": "app_input", "window_id": wid, "nx": 0.5, "ny": 0.5, "buttons": 0, "keys": [], "seq": 6})
    time.sleep(0.8)

    send(c, {"type": "app_detach", "window_id": wid, "seq": 7})
    time.sleep(0.4)
    send(c, {"type": "app_attach", "window_id": wid, "seq": 8})
    _, after = read_frame(r)

    print("前后帧相同:", before == after, "| 字节差:", abs(len(before) - len(after)))
    c.close()
    r.close()
finally:
    proc.terminate()
