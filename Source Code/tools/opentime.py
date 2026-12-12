"""open-time test on an invisible desktop. usage: python -I opentime.py <rounds> <film> <datadir or -> exe1 exe2 ..."""
import sys, os, time, json, ctypes, ctypes.wintypes as wt, statistics as st, shutil, tempfile
sys.stdout.reconfigure(encoding="utf-8")
rounds, film, seed, exes = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4:]
u, k = ctypes.WinDLL("user32", use_last_error=True), ctypes.WinDLL("kernel32", use_last_error=True)
u.CreateDesktopW.restype = wt.HANDLE; u.CreateDesktopW.argtypes = [wt.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p, wt.DWORD, wt.DWORD, ctypes.c_void_p]
name = "rvpopen%d" % os.getpid(); desk = u.CreateDesktopW(name, None, None, 0, 0x10000000, None); assert desk
u.SetThreadDesktop.argtypes = [wt.HANDLE]; assert u.SetThreadDesktop(desk)
class SI(ctypes.Structure):
    _fields_ = [("cb", wt.DWORD), ("r", wt.LPWSTR), ("desk", wt.LPWSTR), ("title", wt.LPWSTR)] + [(c, wt.DWORD) for c in "x y xs ys xc yc fill flags".split()] + [("show", wt.WORD), ("cb2", wt.WORD), ("lp2", ctypes.c_void_p), ("i", wt.HANDLE), ("o", wt.HANDLE), ("e", wt.HANDLE)]
class PI(ctypes.Structure):
    _fields_ = [("p", wt.HANDLE), ("t", wt.HANDLE), ("pid", wt.DWORD), ("tid", wt.DWORD)]
here = os.path.dirname(os.path.abspath(__file__))
def one(exe, n):
    data = os.path.join(here, "d%d" % n); data = os.path.join(here, "k_" + os.path.basename(os.path.dirname(os.path.dirname(exe)))) if seed == "keep" else data; seed == "keep" or shutil.rmtree(data, ignore_errors=True)
    shutil.copytree(seed, data) if seed not in ("-", "keep") else os.makedirs(data, exist_ok=True)
    pipe = r"\\.\pipe\rvp-open-%d-%d" % (os.getpid(), n)
    os.environ["RVP_PIPE"] = pipe; os.environ["RVP_DATA_DIR"] = data
    si = SI(); si.cb = ctypes.sizeof(si); si.desk = "winsta0\\" + name; pi = PI()
    t0 = time.perf_counter()
    assert k.CreateProcessW(exe, ctypes.create_unicode_buffer('"%s" "%s"' % (exe, film)), None, None, False, 0, None, None, ctypes.byref(si), ctypes.byref(pi)), ctypes.get_last_error()
    ms = lambda: (time.perf_counter() - t0) * 1000
    f = None; win = None; r = {}
    try:
        while ms() < 15000:
            if win is None:
                h = u.FindWindowW("RustVideoPlayerMainWindow", None)
                if h and u.IsWindowVisible(wt.HWND(h)): win = ms()
            if f is None:
                try: f = open(pipe, "r+b", buffering=0); r["pipe"] = ms()
                except OSError: time.sleep(.002); continue
            f.write(b"state\n"); b = b""
            while not b.endswith(b"\n"): b += f.read(65536)
            s = json.loads(b); s = s.get("state", s)
            if not s.get("loading") and (s.get("duration") or 0) > 0 and "loaded" not in r: r["loaded"] = ms()
            if (s.get("position") or 0) > 0.0 and "loaded" in r and "play" not in r:
                r["play"] = ms(); r["pos"] = s["position"] * 1000
            if "play" in r and win is not None: break
            time.sleep(.004)
        r["window"] = win or -1
        # second open in the running app
        t1 = time.perf_counter(); f.write(("open " + film2 + "\n").encode()); b = b""
        while not b.endswith(b"\n"): b += f.read(65536)
        r["cmd2"] = (time.perf_counter() - t1) * 1000
        while time.perf_counter() - t1 < 10:
            f.write(b"state\n"); b = b""
            while not b.endswith(b"\n"): b += f.read(65536)
            s = json.loads(b); s = s.get("state", s)
            if not s.get("loading") and (s.get("position") or 0) > 0: r["play2"] = (time.perf_counter() - t1) * 1000; break
            time.sleep(.004)
        f.write(b"quit\n")
        k.WaitForSingleObject(pi.p, 3000)
    finally: k.TerminateProcess(pi.p, 9); f and f.close()
    return r
d = os.path.dirname(film); film2 = next(os.path.join(d, x) for x in sorted(os.listdir(d)) if x.endswith((".mp4", ".mkv")) and os.path.join(d, x) != film)
res = {e: [] for e in exes}; n = 0
for i in range(rounds + 1):
    for e in exes:
        n += 1; x = one(e, n % 4)
        if i: res[e].append(x)
for e, v in res.items():
    print(e[-50:]); print("   ", {q: round(st.median([y[q] for y in v if q in y])) for q in ("window", "pipe", "loaded", "play", "pos", "cmd2", "play2") if any(q in y for y in v)}, "n", len(v))
