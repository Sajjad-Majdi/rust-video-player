"""Run the player NOT hidden, but on its own invisible desktop (nothing shows on the real screen), and read window facts.
usage: python -I desktest.py <exe> <data_dir> <cmdfile>.  Lines: pipe commands, 'sleep N', 'win', 'post <msg> <wparam>', 'cpu N' (CPU seconds and RAM over N seconds)."""
import sys; sys.stdout.reconfigure(encoding="utf-8")
import ctypes, ctypes.wintypes as wt, os, time, json
exe, data, cmdfile = sys.argv[1:4]
u, k = ctypes.WinDLL("user32", use_last_error=True), ctypes.WinDLL("kernel32", use_last_error=True)
u.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
u.CreateDesktopW.restype = wt.HANDLE
u.CreateDesktopW.argtypes = [wt.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p, wt.DWORD, wt.DWORD, ctypes.c_void_p]
name = "rvptest%d" % os.getpid()
desk = u.CreateDesktopW(name, None, None, 0, 0x10000000, None)
assert desk, ctypes.get_last_error()
u.SetThreadDesktop.argtypes = [wt.HANDLE]; assert u.SetThreadDesktop(desk), ctypes.get_last_error()
pipe = r"\\.\pipe\rvp-desk-%d" % os.getpid()
os.environ["RVP_PIPE"] = pipe; os.environ["RVP_DATA_DIR"] = data; os.makedirs(data, exist_ok=True)
class SI(ctypes.Structure):
    _fields_ = [("cb", wt.DWORD), ("r", wt.LPWSTR), ("desk", wt.LPWSTR), ("title", wt.LPWSTR)] + [(c, wt.DWORD) for c in "x y xs ys xc yc fill flags".split()] + [("show", wt.WORD), ("cb2", wt.WORD), ("lp2", ctypes.c_void_p), ("i", wt.HANDLE), ("o", wt.HANDLE), ("e", wt.HANDLE)]
class PI(ctypes.Structure):
    _fields_ = [("p", wt.HANDLE), ("t", wt.HANDLE), ("pid", wt.DWORD), ("tid", wt.DWORD)]
si = SI(); si.cb = ctypes.sizeof(si); si.desk = "winsta0\\" + name; pi = PI()
assert k.CreateProcessW(exe, ctypes.create_unicode_buffer('"%s"' % exe), None, None, False, 0, None, None, ctypes.byref(si), ctypes.byref(pi)), ctypes.get_last_error()
import atexit
atexit.register(lambda: k.TerminateProcess(pi.p, 9))
f = None
for _ in range(100):
    try: f = open(pipe, "r+b", buffering=0); break
    except OSError: time.sleep(.1)
assert f, "no pipe"
u.FindWindowW.restype = wt.HWND
hwnd = None
for _ in range(50):
    hwnd = u.FindWindowW("RustVideoPlayerMainWindow", None)
    if hwnd: break
    time.sleep(.1)
u.FindWindowExW.restype = wt.HWND; u.FindWindowExW.argtypes = [wt.HWND, wt.HWND, wt.LPCWSTR, wt.LPCWSTR]
def win():
    r, c, v = wt.RECT(), wt.RECT(), wt.RECT()
    u.GetWindowRect(wt.HWND(hwnd), ctypes.byref(r)); u.GetClientRect(wt.HWND(hwnd), ctypes.byref(c))
    ch = u.FindWindowExW(hwnd, None, "RustVideoPlayerVideoChild", None); u.GetWindowRect(wt.HWND(ch), ctypes.byref(v))
    t = lambda q: (q.left, q.top, q.right, q.bottom)
    g = u.FindWindowExW(ch, None, None, None); gr = wt.RECT(); u.GetWindowRect(wt.HWND(g), ctypes.byref(gr)) if g else None
    st = u.GetWindowLongW(wt.HWND(hwnd), -16) & 0xffffffff
    return f"rect {t(r)} client {t(c)} video {t(v)} mpv {t(gr)} zoomed {u.IsZoomed(wt.HWND(hwnd))} iconic {u.IsIconic(wt.HWND(hwnd))} visible {u.IsWindowVisible(wt.HWND(hwnd))} style {st:08x} => {'FULLSCREEN' if (r.left<=0 and r.top<=0 and r.right>=1920 and r.bottom>=1080) and (not (st>>24&1) or (st&0xC00000)!=0xC00000) else 'window'} for other apps"
def send(c):
    f.write((c + "\n").encode()); b = b""
    while not b.endswith(b"\n"):
        x = f.read(65536)
        if not x: break
        b += x
    return b.decode("utf-8", "replace").strip()
def cputime():
    a = [wt.FILETIME() for _ in range(4)]; k.GetProcessTimes(wt.HANDLE(pi.p), *[ctypes.byref(x) for x in a])
    return sum((x.dwHighDateTime << 32 | x.dwLowDateTime) for x in a[2:]) / 1e7
def ram():
    b = (ctypes.c_size_t * 10)(); ctypes.WinDLL("psapi").GetProcessMemoryInfo(wt.HANDLE(pi.p), ctypes.byref(b), ctypes.sizeof(b))
    return b[2] // 1048576
for line in open(cmdfile, encoding="utf-8"):
    line = line.strip()
    if not line or line[0] == "#": continue
    if line.startswith("sleep "): time.sleep(float(line.split()[1])); continue
    if line.startswith("cpu "):
        n = float(line.split()[1]); c0 = cputime(); time.sleep(n); print(f"   cpu {cputime() - c0:.3f} s in {n:g} s, ram {ram()} MB"); continue
    if line == "win": print("  ", win()); continue
    if line.startswith("post "):
        a = [int(x, 0) for x in line.split()[1:]]; u.PostMessageW(wt.HWND(hwnd), a[0], a[1], a[2] if len(a) > 2 else 0); print(">", line); continue
    if line.startswith("style "):
        a = [int(x, 0) for x in line.split()[1:]]; st = u.GetWindowLongW(wt.HWND(hwnd), -16); u.SetWindowLongW(wt.HWND(hwnd), -16, ctypes.c_long((st & ~a[0] | a[1]) & 0xffffffff)); print(">", line); continue
    if line.startswith("show "): u.ShowWindow(wt.HWND(hwnd), int(line.split()[1])); print(">", line); continue
    a = send(line)
    if line == "state":
        try: s = json.loads(a); s = s.get("state", s); a = str({q: s.get(q) for q in ("title", "position", "paused", "fullscreen", "error", "playlist_index")})
        except Exception: pass
    print(">", line, "\n  ", a[:400])
    if line == "quit": break
k.WaitForSingleObject(pi.p, 5000); ec = wt.DWORD(); k.GetExitCodeProcess(pi.p, ctypes.byref(ec)); print("exit", ec.value)
