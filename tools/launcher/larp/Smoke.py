"""Bounded menu smoke using the packaged launcher's actual Quality plans."""
import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path

import shutil
import subprocess as sp
import sys
import time
import xml.etree.ElementTree as xml

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from larp_experiment import complete_warm, run

launcher, game, scratch, seed = (Path(p).resolve() for p in sys.argv[1:5])
slow_catalog = Path(sys.argv[5]).resolve() if len(sys.argv) == 6 else None
scratch.mkdir()
profile = xml.Element('profile')
xml.SubElement(profile, 'setting', key='LARP_UPSCALER').text = 'dlss'
if slow_catalog is not None:
    xml.SubElement(profile, 'setting', key='pipeline-scope').text = 'slow'
xml.ElementTree(profile).write(scratch / 'launcher-larp.xml', encoding='utf-8')
sp.run([launcher, '--setup-runtime', scratch, scratch / 'setup.log'], check=True)
def plan(mode):
    output = scratch / (mode + '.xml')
    sp.run([launcher, '--export-plan', mode, str(scratch), str(game), str(output)], check=True)
    p = xml.parse(output).getroot()
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(('LARP_', 'VICTORY_'))}
    env.update((item.attrib['key'], item.text or '') for item in p.findall('env'))
    return '"' + p.attrib['exe'] + '" ' + p.attrib['args'], Path(p.attrib['cwd']), env

warm, cwd, env = plan('warm')
for kind in ('cache', 'data'):
    shutil.copytree(seed / kind, cwd / kind)
if slow_catalog is not None:
    shutil.copyfile(slow_catalog, env['LARP_NIGHTDRIVE_PIPELINE_LIST'])
log = scratch / 'warm.log'
warm_windows = set()
def observe_warm(pid):
    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def inspect(hwnd, _):
        owner = w.DWORD()
        c.windll.user32.GetWindowThreadProcessId(hwnd, c.byref(owner))
        if owner.value == pid:
            window_class = c.create_unicode_buffer(256)
            c.windll.user32.GetClassNameW(hwnd, window_class, len(window_class))
            warm_windows.add((window_class.value, bool(c.windll.user32.IsWindowVisible(hwnd))))
        return True
    c.windll.user32.EnumWindows(inspect, 0)
if run(warm, cwd, env, log, timeout=1200, observe=observe_warm) or not complete_warm(log.read_text(errors='replace'), require_list_only=True):
    raise SystemExit('Package warm did not complete; see ' + str(log))
assert warm_windows and not any(visible for _, visible in warm_windows), f'Expected only hidden preparation windows, observed {warm_windows}'
print('Pipeline preparation completed without a visible game window.', flush=True)
play, cwd2, env2 = plan('play')
assert env['LARP_NIGHTDRIVE_BACKGROUND_PREP'] == '1'
assert play == warm and cwd == cwd2 and {k:v for k,v in env.items() if k not in ('LARP_PRELOAD', 'LARP_NIGHTDRIVE_BACKGROUND_PREP')} == env2
log = scratch / 'play.log'
with log.open('wb') as sink, sp.Popen(play, cwd=cwd, env=env2, stdout=sink, stderr=sp.STDOUT, stdin=sp.DEVNULL) as proc:
    start = time.monotonic()
    marker = False
    requested_stop = False
    try:
        with log.open('rb') as read:
            tail = b''
            while proc.poll() is None and time.monotonic() - start < 420:
                chunk = tail + read.read()
                if b'the title gets its input' in chunk:
                    marker = True
                    break
                tail = chunk[-64:]
                time.sleep(.25)
    finally:
        if proc.poll() is None:
            requested_stop = True
            @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
            def close(hwnd, _):
                pid = w.DWORD()
                c.windll.user32.GetWindowThreadProcessId(hwnd, c.byref(pid))
                if pid.value == proc.pid:
                    c.windll.user32.PostMessageW(hwnd, 0x10, 0, 0)
                return True
            c.windll.user32.EnumWindows(close, 0)
            try:
                proc.wait(timeout=15)
            except sp.TimeoutExpired:
                try:
                    sp.run(['taskkill', '/PID', str(proc.pid), '/T', '/F'], stdin=sp.DEVNULL, capture_output=True)
                finally:
                    if proc.poll() is None:
                        proc.kill()
    print(f'menu_input_released={marker} requested_stop={requested_stop} exit={proc.wait()} elapsed={time.monotonic()-start:.1f}', flush=True)
    if not marker or (proc.returncode and not requested_stop):
        raise SystemExit(1)
