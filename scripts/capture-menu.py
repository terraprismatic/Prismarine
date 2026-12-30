"""Capture native TH19 menu-test client frames from the private-trial package."""

import argparse
import ctypes as C
from ctypes import wintypes as W
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import uuid


PROFILE = Path('ShanghaiAlice/th19')
LOG = Path('modules/prismarine-lab.jsonl')
MODES = {640: 3, 1280: 5}
DEFAULT_STEPS = (5, 7, 11, 12, 14, 22, 27, 28, 30, 33, 35, 39, 41, 44, 46, 48, 49)
TIMEOUT = 85


def steps_arg(value):
    try:
        steps = tuple(sorted({int(item) for item in value.split(',')}))
        if not steps or not all(0 <= step <= 999 for step in steps):
            raise ValueError
        return steps
    except ValueError:
        raise argparse.ArgumentTypeError('expected comma-separated step indices (0–999)') from None


def seed_profile(source, temp_appdata, width):
    source = source / PROFILE
    cfg = bytearray((source / 'th19.cfg').read_bytes())
    if (len(cfg) != 256 or cfg[:4] != b'\x06\x00\x19\x00'
            or any(v >= limit for v, limit in zip(cfg[196:202], (2, 3, 2, 10, 3, 3)))):
        raise ValueError('Unrecognized v1.10c th19.cfg')
    if cfg[209] & 1:
        raise ValueError('Seed th19.cfg has the startup display prompt enabled; use a seed without it')
    cfg[199] = MODES[width]
    dest = temp_appdata / PROFILE
    dest.mkdir(parents=True)
    (dest / 'th19.cfg').write_bytes(cfg)
    for name in ('scoreth19.dat', 'scoreth19bak.dat'):
        if (source / name).exists():
            shutil.copyfile(source / name, dest / name)


def open_log(path, flags):
    # A final poll can overlap the launcher's post-exit archive and removal.
    # Python's normal Windows open omits FILE_SHARE_DELETE, leaving staging behind.
    import _winapi
    import msvcrt
    share = 1 | 2 | 4  # FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    handle = _winapi.CreateFile(path, _winapi.GENERIC_READ, share, 0,
                                _winapi.OPEN_EXISTING, 0, 0)
    try:
        return msvcrt.open_osfhandle(handle, os.O_RDONLY | os.O_BINARY)
    except OSError:
        _winapi.CloseHandle(handle)
        raise


class LogTail:
    def __init__(self, path):
        self.path = path
        self.offset = 0

    def read(self):
        try:
            log = open(self.path, 'rb', opener=open_log if os.name == 'nt' else None)
        except FileNotFoundError:
            return []
        rows = []
        # Close between polls so the launcher can archive and remove its log.
        with log:
            log.seek(self.offset)
            for _ in range(128):
                line = log.readline(65537)
                if len(line) > 65536:
                    raise ValueError('Oversized menu log record')
                if not line.endswith(b'\n'):
                    break
                self.offset += len(line)
                row = json.loads(line)
                if not isinstance(row, dict):
                    raise ValueError('Expected a JSON object in the menu log')
                rows.append(row)
        return rows


def bind(dll, name, result, *args):
    fn = getattr(dll, name)
    fn.restype = result
    fn.argtypes = args
    return fn


class JobLimits(C.Structure):
    _fields_ = [('process_time', C.c_int64), ('job_time', C.c_int64),
                ('flags', W.DWORD), ('min_ws', C.c_size_t), ('max_ws', C.c_size_t),
                ('active_limit', W.DWORD), ('affinity', C.c_size_t),
                ('priority', W.DWORD), ('scheduling', W.DWORD)]


class ExtendedJobLimits(C.Structure):
    _fields_ = [('basic', JobLimits), ('io_counters', C.c_uint64 * 6),
                ('memory_limits_and_peaks', C.c_size_t * 4)]


class Win32:
    def __init__(self):
        k = C.WinDLL('kernel32', use_last_error=True)
        u = C.WinDLL('user32', use_last_error=True)
        g = C.WinDLL('gdi32', use_last_error=True)
        h, d, b, p = W.HANDLE, W.DWORD, W.BOOL, C.c_void_p
        self.create_job = bind(k, 'CreateJobObjectW', h, p, W.LPCWSTR)
        self.open_job = bind(k, 'OpenJobObjectW', h, d, b, W.LPCWSTR)
        self.set_job = bind(k, 'SetInformationJobObject', b, h, C.c_int, p, d)
        self.assign = bind(k, 'AssignProcessToJobObject', b, h, h)
        self.close = bind(k, 'CloseHandle', b, h)
        self.open_process = bind(k, 'OpenProcess', h, d, b, d)
        self.in_job = bind(k, 'IsProcessInJob', b, h, h, C.POINTER(b))
        self.image_name = bind(k, 'QueryFullProcessImageNameW', b, h, d, W.LPWSTR, C.POINTER(d))
        self.wait = bind(k, 'WaitForSingleObject', d, h, d)
        self.dpi = bind(u, 'SetThreadDpiAwarenessContext', h, h)
        self.foreground = bind(u, 'GetForegroundWindow', h)
        self.window_pid = bind(u, 'GetWindowThreadProcessId', d, h, C.POINTER(d))
        self.iconic = bind(u, 'IsIconic', b, h)
        self.rect = bind(u, 'GetClientRect', b, h, C.POINTER(W.RECT))
        self.get_dc = bind(u, 'GetDC', h, h)
        self.release_dc = bind(u, 'ReleaseDC', C.c_int, h, h)
        self.print_window = bind(u, 'PrintWindow', b, h, h, W.UINT)
        self.memory_dc = bind(g, 'CreateCompatibleDC', h, h)
        self.bitmap = bind(g, 'CreateCompatibleBitmap', h, h, C.c_int, C.c_int)
        self.select = bind(g, 'SelectObject', h, h, h)
        self.delete = bind(g, 'DeleteObject', b, h)
        self.delete_dc = bind(g, 'DeleteDC', b, h)
        self.dibits = bind(g, 'GetDIBits', C.c_int, h, h, W.UINT, W.UINT, p, p, W.UINT)

    def game_handle(self, pid, exe, job_name):
        # Query and synchronize only; never open an unrelated process for termination.
        process = self.open_process(0x101000, False, pid)
        if not process:
            raise C.WinError(C.get_last_error())
        verified = False
        try:
            job = self.open_job(4, False, job_name)  # JOB_OBJECT_QUERY
            if not job:
                raise C.WinError(C.get_last_error())
            try:
                member = W.BOOL()
                if not self.in_job(process, job, C.byref(member)) or not member.value:
                    raise ValueError('Menu log PID is not in this capture run')
            finally:
                self.close(job)
            name = C.create_unicode_buffer(32768)
            size = W.DWORD(len(name))
            if not self.image_name(process, 0, name, C.byref(size)):
                raise C.WinError(C.get_last_error())
            if Path(name.value).resolve() != exe:
                raise ValueError('Menu log PID is not the requested th19.exe')
            verified = True
            return process
        finally:
            if not verified:
                self.close(process)

    def matching_window(self, pid, process):
        hwnd = self.foreground()
        owner = W.DWORD()
        if (hwnd and self.window_pid(hwnd, C.byref(owner)) and owner.value == pid
                and not self.iconic(hwnd) and self.wait(process, 0) == 258):  # WAIT_TIMEOUT: alive
            return hwnd
        return None

    def capture(self, pid, process, width):
        hwnd = self.matching_window(pid, process)
        if not hwnd:
            return None
        height = width * 3 // 4
        rect = W.RECT()
        if not self.rect(hwnd, C.byref(rect)) or (rect.right, rect.bottom) != (width, height):
            return None
        screen = self.get_dc(None)
        if not screen:
            return None
        dc = bitmap = None
        try:
            dc = self.memory_dc(screen)
            bitmap = self.bitmap(screen, width, height)
            if not dc or not bitmap:
                return None
            old = self.select(dc, bitmap)
            if not old or old == C.c_void_p(-1).value:
                return None
            try:
                if self.matching_window(pid, process) != hwnd or not self.print_window(hwnd, dc, 3):
                    return None
            finally:
                self.select(dc, old)
            if self.matching_window(pid, process) != hwnd:
                return None
            size = width * height * 4
            info = struct.pack('<IiiHHIIiiII', 40, width, height, 1, 32, 0, size, 0, 0, 0, 0)
            bmi = C.create_string_buffer(info)
            pixels = C.create_string_buffer(size)
            if self.dibits(dc, bitmap, 0, height, pixels, bmi, 0) != height:
                return None
            header = struct.pack('<2sIHHI', b'BM', size + 54, 0, 0, 54)
            return header, info, pixels
        finally:
            if dc:
                self.delete_dc(dc)
            if bitmap:
                self.delete(bitmap)
            self.release_dc(None, screen)


def monitor(args, api, launcher, job_name):
    tail = LogTail(args.game / LOG)
    pid = process = None
    selected = set(args.steps)
    saved = set()
    pending = None
    burst = None
    burst_saved = 0
    completed = False

    def save(stem):
        frame = api.capture(pid, process, args.width)
        if frame is None:
            return False
        path = args.output / (stem + '.bmp')
        with path.open('xb') as out:
            for part in frame:
                out.write(part)
        print(path, flush=True)
        return True

    try:
        while True:
            status = launcher.poll()
            rows = [] if completed else tail.read()
            now = time.monotonic()
            for row in rows:
                event = row.get('event')
                if process is None:
                    pid = row.get('pid')
                    if event != 'offline_lab_loaded' or type(pid) is not int or pid <= 0:
                        raise ValueError('Expected a fresh offline_lab_loaded PID as the first record')
                    process = api.game_handle(pid, (args.game / 'th19.exe').resolve(), job_name)
                    print(f'TH19 PID: {pid}', flush=True)
                    continue
                if event == 'offline_lab_loaded':
                    raise ValueError('Unexpected second startup event in menu log')
                if event == 'title_test_complete':
                    completed = True
                    pending = burst = None
                if event != 'title_test_step':
                    continue
                index, screen = row.get('index'), row.get('screen')
                if (type(index) is not int or not 0 <= index <= 999
                                        or not isinstance(screen, str) or not 1 <= len(screen) <= 24
                                        or not screen.isascii() or not screen.isalpha()):
                    raise ValueError('Invalid title_test_step record')
                # A newer checkpoint supersedes an uncaptured older checkpoint.
                pending = (index, screen, now + 0.060) if index in selected - saved else None
                burst = ((index, 0, now + 0.080, now + 0.500)
                         if args.burst and index in (5, 9) and screen == 'title' else None)
            if pending:
                index, screen, expires = pending
                if now >= expires:
                    pending = None
                elif save(f'step-{index:02d}-{screen}'):
                    saved.add(index)
                    pending = None
            if burst:
                index, shot, due, expires = burst
                now = time.monotonic()
                if now >= expires:
                    burst = None
                elif now >= due:
                    if save(f'burst-{index:02d}-{shot:02d}'):
                        burst_saved += 1
                    burst = (index, shot + 1, due + 0.045, expires) if shot < 8 else None
            if status is not None:
                missing = sorted(selected - saved)
                print(f'Launcher exit: {status}; test complete event: {completed}; '
                      f'saved steps: {sorted(saved)}; missing steps: {missing}; '
                      f'burst frames: {burst_saved}', flush=True)
                return status or (1 if missing or not completed else 0)
            time.sleep(0.008)
    finally:
        if process:
            api.close(process)


def worker(args, job_name):
    if sys.stdin.buffer.read(1) != b'1':
        return 1  # Parent must assign us to the job before we can launch anything.
    api = Win32()
    if not api.dpi(C.c_void_p(-4)):  # Per-monitor DPI aware v2: physical client dimensions.
        raise C.WinError(C.get_last_error())
    with (args.output / 'launcher.log').open('xb') as log:
        launcher = subprocess.Popen([str(args.launcher), '--menu-test'],
                                    cwd=args.launcher.parent, stdin=subprocess.DEVNULL,
                                    stdout=log, stderr=subprocess.STDOUT)
        return monitor(args, api, launcher, job_name)


def supervise(args):
    args.launcher = args.launcher.resolve(strict=True)
    args.game = args.game.resolve(strict=True)
    if not args.launcher.is_file() or not (args.game / 'th19.exe').is_file():
        raise ValueError('Specify the packaged launcher executable and a TH19 game directory')
    for name in ('th19loader.dll', 'th19_prismarine.dll'):
        if not (args.launcher.parent / name).is_file():
            raise ValueError(f'Missing {name} beside the launcher; extract the complete private trial')
    for name in ('modules', 'd3d9.dll'):
        if os.path.lexists(args.game / name):
            raise ValueError(f'Existing {name} in the game directory; use a clean standalone install')
    appdata = os.environ.get('APPDATA')
    if not appdata or not Path(appdata).is_absolute():
        raise ValueError('APPDATA must point to the existing TH19 seed profile root')
    api = Win32()
    target = Path(__file__).resolve().parents[1] / 'target'
    target.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='menu-appdata-', dir=target) as profile:
        seed_profile(Path(appdata), Path(profile), args.width)
        args.output.mkdir(parents=True, exist_ok=True)
        output = Path(tempfile.mkdtemp(prefix='menu-', dir=args.output.resolve()))
        print(f'Capture directory: {output}\nLauncher log: {output / "launcher.log"}\n'
              f'Launcher native archives (when collected): {args.launcher.parent / "logs"}', flush=True)
        env = os.environ.copy()
        env['APPDATA'] = profile
        env['PRISMARINE_TH19'] = str(args.game)
        env.pop('PRISMARINE_SIGNAL_URL', None)
        job_name = f'PrismarineMenu-{uuid.uuid4().hex}'
        job = api.create_job(None, job_name)
        if not job:
            raise C.WinError(C.get_last_error())
        child = None
        assigned = False
        try:
            limits = ExtendedJobLimits()
            limits.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            if not api.set_job(job, 9, C.byref(limits), C.sizeof(limits)):
                raise C.WinError(C.get_last_error())
            cmd = [sys.executable, str(Path(__file__).resolve()), '--worker', job_name,
                   '--launcher', str(args.launcher), '--game', str(args.game),
                   '--output', str(output), '--width', str(args.width),
                   '--steps', ','.join(map(str, args.steps))]
            if args.burst:
                cmd.append('--burst')
            child = subprocess.Popen(cmd, stdin=subprocess.PIPE, env=env)
            handle = api.open_process(0x101, False, child.pid)  # SET_QUOTA | TERMINATE
            if not handle:
                raise C.WinError(C.get_last_error())
            try:
                assigned = bool(api.assign(job, handle))
                if not assigned:
                    raise C.WinError(C.get_last_error())
            finally:
                api.close(handle)
            with child.stdin:
                child.stdin.write(b'1')
            return child.wait(timeout=TIMEOUT)
        except subprocess.TimeoutExpired:
            print(f'Capture timed out after {TIMEOUT} seconds; stopping this run.', file=sys.stderr)
            return 124
        finally:
            api.close(job)
            if child is not None:
                child.stdin.close()
                if not assigned and child.poll() is None:
                    child.kill()
                child.wait(timeout=5)
                if any(os.path.lexists(args.game / name) for name in ('modules', 'd3d9.dll')):
                    print('Launcher staging remains; see docs/private-trial.md for recovery. '
                          'The helper will not remove game files.', file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--launcher', type=Path, required=True, help='packaged prismarine-versus.exe')
    parser.add_argument('--game', type=Path, required=True, help='clean standalone v1.10c directory')
    parser.add_argument('--output', type=Path, required=True, help='parent for a new capture directory')
    parser.add_argument('--width', type=int, choices=MODES, required=True)
    parser.add_argument('--steps', type=steps_arg, default=DEFAULT_STEPS,
                        help=f'comma-separated zero-based indices (default: {DEFAULT_STEPS})')
    parser.add_argument('--burst', action='store_true', help='sample transitions starting at steps 5 and 9')
    parser.add_argument('--worker', help=argparse.SUPPRESS)
    args = parser.parse_args()
    if os.name != 'nt':
        parser.error('Windows is required')
    try:
        return worker(args, args.worker) if args.worker else supervise(args)
    except KeyboardInterrupt:
        return 130
    except (OSError, ValueError, TypeError, subprocess.SubprocessError) as exc:
        print(f'capture-menu: {exc}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
