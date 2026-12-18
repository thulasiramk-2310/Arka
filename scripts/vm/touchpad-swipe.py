#!/usr/bin/env python3
"""Make a virtual multitouch touchpad in the VM and swipe on it.

Run as root INSIDE the test VM (it needs /dev/uinput). Never run it on the host: the
compositor there would see the fake touchpad and react to the swipe.

    touchpad-swipe.py up|down|left|right [--fingers 3] [--hold-device SECONDS]
    touchpad-swipe.py --selftest        # builds the structs, opens nothing

The device is a USB touchpad (pointer + buttonpad), 0-1200 x 0-800 at 12 units/mm, five slots.
A swipe moves the fingers together about 40 mm in about 300 ms, one SYN_REPORT every 10 ms,
then lifts them. Python 3 standard library only. ioctl numbers are for x86_64 (and any
Linux ABI that uses the generic _IOC layout).
"""
import argparse
import fcntl
import os
import struct
import sys
import time

# --- ioctl numbers: _IOC(dir, type, nr, size) = dir<<30 | size<<16 | type<<8 | nr -----------
_NONE, _WRITE = 0, 1


def _ioc(d, t, nr, size):
    return (d << 30) | (size << 16) | (ord(t) << 8) | nr


UINPUT_SETUP_FMT = "<HHHH80sI"   # struct input_id {bustype,vendor,product,version}, name[80], ff_effects_max
ABS_SETUP_FMT = "<H2xiiiiii"      # u16 code, 2 bytes padding, struct input_absinfo (6 x s32)
EVENT_FMT = "<qqHHi"              # struct input_event on 64-bit: timeval (2 x 8), type, code, value
SIZE_SETUP = struct.calcsize(UINPUT_SETUP_FMT)
SIZE_ABS_SETUP = struct.calcsize(ABS_SETUP_FMT)
SIZE_EVENT = struct.calcsize(EVENT_FMT)

UI_DEV_CREATE = _ioc(_NONE, "U", 1, 0)
UI_DEV_DESTROY = _ioc(_NONE, "U", 2, 0)
UI_DEV_SETUP = _ioc(_WRITE, "U", 3, SIZE_SETUP)
UI_ABS_SETUP = _ioc(_WRITE, "U", 4, SIZE_ABS_SETUP)
UI_SET_EVBIT = _ioc(_WRITE, "U", 100, 4)
UI_SET_KEYBIT = _ioc(_WRITE, "U", 101, 4)
UI_SET_ABSBIT = _ioc(_WRITE, "U", 103, 4)
UI_SET_PROPBIT = _ioc(_WRITE, "U", 110, 4)

# --- input event codes -----------------------------------------------------------------------
EV_SYN, EV_KEY, EV_ABS = 0x00, 0x01, 0x03
SYN_REPORT = 0
BTN_LEFT, BTN_TOUCH = 0x110, 0x14A
BTN_TOOL_FINGER, BTN_TOOL_DOUBLETAP, BTN_TOOL_TRIPLETAP, BTN_TOOL_QUADTAP = 0x145, 0x14D, 0x14E, 0x14F
ABS_X, ABS_Y = 0x00, 0x01
ABS_MT_SLOT, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_TRACKING_ID = 0x2F, 0x35, 0x36, 0x39
INPUT_PROP_POINTER, INPUT_PROP_BUTTONPAD = 0, 2
BUS_USB = 0x03

W, H, RES = 1200, 800, 12          # units, units, units per mm
SLOTS = 5
TOOL_FOR = {1: BTN_TOOL_FINGER, 2: BTN_TOOL_DOUBLETAP, 3: BTN_TOOL_TRIPLETAP, 4: BTN_TOOL_QUADTAP}
DISTANCE_MM, DURATION_S, FRAME_S = 40, 0.300, 0.010
SPACING = 8 * RES                  # fingers about 8 mm apart


def setup_struct():
    return struct.pack(UINPUT_SETUP_FMT, BUS_USB, 0x1209, 0x7A11, 1, b"ArkaOS test touchpad", 0)


def abs_setup(code, lo, hi, res):
    # code, then input_absinfo: value, minimum, maximum, fuzz, flat, resolution
    return struct.pack(ABS_SETUP_FMT, code, 0, lo, hi, 0, 0, res)


def event(etype, code, value, t=0.0):
    return struct.pack(EVENT_FMT, int(t), int((t % 1) * 1_000_000), etype, code, value)


def selftest():
    sizes = {"uinput_setup": SIZE_SETUP, "uinput_abs_setup": SIZE_ABS_SETUP, "input_event": SIZE_EVENT}
    expected = {"uinput_setup": 92, "uinput_abs_setup": 28, "input_event": 24}
    for k, v in sizes.items():
        print(f"sizeof(struct {k}) = {v}")
    assert sizes == expected, (sizes, expected)
    assert len(setup_struct()) == 92 and len(abs_setup(ABS_X, 0, W, RES)) == 28 and len(event(EV_SYN, 0, 0)) == 24
    nums = {"UI_DEV_CREATE": 0x5501, "UI_DEV_DESTROY": 0x5502, "UI_DEV_SETUP": 0x405C5503,
            "UI_ABS_SETUP": 0x401C5504, "UI_SET_EVBIT": 0x40045564, "UI_SET_KEYBIT": 0x40045565,
            "UI_SET_ABSBIT": 0x40045567, "UI_SET_PROPBIT": 0x4004556E}
    for k, want in nums.items():
        got = globals()[k]
        print(f"{k} = {got:#010x}")
        assert got == want, (k, hex(got), hex(want))
    print("selftest ok (no device opened)")


class Pad:
    def __init__(self):
        self.fd = os.open("/dev/uinput", os.O_WRONLY | os.O_NONBLOCK)
        for ev in (EV_KEY, EV_ABS, EV_SYN):
            fcntl.ioctl(self.fd, UI_SET_EVBIT, ev)
        for k in (BTN_LEFT, BTN_TOUCH, BTN_TOOL_FINGER, BTN_TOOL_DOUBLETAP, BTN_TOOL_TRIPLETAP, BTN_TOOL_QUADTAP):
            fcntl.ioctl(self.fd, UI_SET_KEYBIT, k)
        for p in (INPUT_PROP_POINTER, INPUT_PROP_BUTTONPAD):
            fcntl.ioctl(self.fd, UI_SET_PROPBIT, p)
        fcntl.ioctl(self.fd, UI_DEV_SETUP, setup_struct())
        for code, lo, hi, res in ((ABS_X, 0, W, RES), (ABS_Y, 0, H, RES),
                                  (ABS_MT_SLOT, 0, SLOTS - 1, 0), (ABS_MT_TRACKING_ID, 0, 65535, 0),
                                  (ABS_MT_POSITION_X, 0, W, RES), (ABS_MT_POSITION_Y, 0, H, RES)):
            fcntl.ioctl(self.fd, UI_SET_ABSBIT, code)
            fcntl.ioctl(self.fd, UI_ABS_SETUP, abs_setup(code, lo, hi, res))
        fcntl.ioctl(self.fd, UI_DEV_CREATE)

    def send(self, etype, code, value):
        os.write(self.fd, event(etype, code, value, time.time()))

    def syn(self):
        self.send(EV_SYN, SYN_REPORT, 0)

    def close(self):
        fcntl.ioctl(self.fd, UI_DEV_DESTROY)
        os.close(self.fd)


def swipe(pad, direction, fingers):
    if not 1 <= fingers <= 4:
        raise SystemExit("--fingers must be 1 to 4")
    dx, dy = {"up": (0, -1), "down": (0, 1), "left": (-1, 0), "right": (1, 0)}[direction]
    travel = DISTANCE_MM * RES
    cx = W // 2 - dx * travel // 2
    cy = H // 2 - dy * travel // 2
    # fingers spread across the axis the swipe does not move along
    px, py = (SPACING, 0) if dx == 0 else (0, SPACING // 2)
    offs = [(i - (fingers - 1) / 2) for i in range(fingers)]

    def pos(i, f):
        return (int(cx + dx * travel * f + offs[i] * px), int(cy + dy * travel * f + offs[i] * py))

    base = int(time.time()) & 0x7FFF
    # touch down
    for i in range(fingers):
        pad.send(EV_ABS, ABS_MT_SLOT, i)
        pad.send(EV_ABS, ABS_MT_TRACKING_ID, base + i)
        x, y = pos(i, 0)
        pad.send(EV_ABS, ABS_MT_POSITION_X, x)
        pad.send(EV_ABS, ABS_MT_POSITION_Y, y)
    x, y = pos(0, 0)
    pad.send(EV_KEY, BTN_TOUCH, 1)
    pad.send(EV_KEY, TOOL_FOR[fingers], 1)
    pad.send(EV_ABS, ABS_X, x)
    pad.send(EV_ABS, ABS_Y, y)
    pad.syn()
    time.sleep(FRAME_S)
    # move together
    frames = round(DURATION_S / FRAME_S)
    for n in range(1, frames + 1):
        f = n / frames
        for i in range(fingers):
            pad.send(EV_ABS, ABS_MT_SLOT, i)
            x, y = pos(i, f)
            pad.send(EV_ABS, ABS_MT_POSITION_X, x)
            pad.send(EV_ABS, ABS_MT_POSITION_Y, y)
        x, y = pos(0, f)
        pad.send(EV_ABS, ABS_X, x)
        pad.send(EV_ABS, ABS_Y, y)
        pad.syn()
        time.sleep(FRAME_S)
    # lift
    for i in range(fingers):
        pad.send(EV_ABS, ABS_MT_SLOT, i)
        pad.send(EV_ABS, ABS_MT_TRACKING_ID, -1)
    pad.send(EV_KEY, TOOL_FOR[fingers], 0)
    pad.send(EV_KEY, BTN_TOUCH, 0)
    pad.syn()


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("direction", nargs="?", choices=["up", "down", "left", "right"])
    ap.add_argument("--fingers", type=int, default=3)
    ap.add_argument("--hold-device", type=float, default=0.0, metavar="SECONDS",
                    help="keep the device alive this long after the swipe (and 1 s before it)")
    ap.add_argument("--selftest", action="store_true", help="build the structs, print sizes, open nothing")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    if not a.direction:
        ap.error("direction is required")
    if os.geteuid() != 0:
        sys.exit("run as root inside the VM")
    pad = Pad()
    try:
        time.sleep(1.0)  # let udev and the compositor pick the new device up
        swipe(pad, a.direction, a.fingers)
        time.sleep(a.hold_device)
    finally:
        pad.close()


if __name__ == "__main__":
    main()
