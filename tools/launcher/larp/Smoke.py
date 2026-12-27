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
early_queue = os.environ.get('ND_SMOKE_EARLY_PLAY_QUEUE') == '1'
xml.SubElement(profile, 'setting', key='play-pipeline-queue').text = 'early' if early_queue else 'on-demand'
# The QA seed need not contain a slow list, even when Quality defaults to it.
xml.SubElement(profile, 'setting', key='pipeline-scope').text = 'slow' if slow_catalog is not None else 'known'
# ND_SMOKE_DRAW_TIMES=1 turns on the runtime's per-draw CPU timing line, so a
# smoke run proves the switch reaches the runtime and reports.
if os.environ.get('ND_SMOKE_DRAW_TIMES') == '1':
    xml.SubElement(profile, 'setting', key='LARP_DRAW_TIMES').text = '1'
vise_bundle = os.environ.get('ND_SMOKE_VISE_BUNDLE')
if vise_bundle:
    xml.SubElement(profile, 'setting', key='nightdrive-vise').text = '1'
    # Do not let unrelated mods in larp's shared user folder contaminate this check.
    xml.SubElement(profile, 'setting', key='LARP_NO_MODS').text = '1'
xml.ElementTree(profile).write(scratch / 'launcher-larp.xml', encoding='utf-8')
sp.run([launcher, '--setup-runtime', scratch, scratch / 'setup.log'], check=True)
if vise_bundle:
    sp.run([launcher, '--install-vise', vise_bundle, scratch, scratch / 'vise-install.log'], check=True)
def plan(mode):
    output = scratch / (mode + '.xml')
    sp.run([launcher, '--export-current-plan', mode, str(scratch), str(game), str(output)], check=True)
    p = xml.parse(output).getroot()
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(('LARP_', 'VICTORY_', 'VISE_'))}
    env.update((item.attrib['key'], item.text or '') for item in p.findall('env'))
    return '"' + p.attrib['exe'] + '" ' + p.attrib['args'], Path(p.attrib['cwd']), env

warm, cwd, env = plan('warm')

# Seeding the scratch session used to copy the whole cache: dstorage, pipelines
# and shaders together are tens of gigabytes, and a full copy per run is what
# filled the drive. The cache files are content addressed, so a hardlink shares
# the bytes with the seed and costs nothing. Set LARP_SMOKE_SEED_LINK=1 to link.
# A hardlink cannot cross volumes, so the scratch has to sit on the same one as
# the seed; say so plainly rather than quietly copying tens of gigabytes.
if os.environ.get('LARP_SMOKE_SEED_LINK') == '1':
    # Compare the scratch root, not the session folder: copytree makes that
    # folder's parents itself, so it does not exist yet.
    if os.stat(seed).st_dev != os.stat(scratch).st_dev:
        raise SystemExit(
            'LARP_SMOKE_SEED_LINK=1 needs the scratch on the same volume as the seed '
            '(seed=%s, scratch=%s); move the scratch or unset the variable'
            % (seed, scratch)
        )
    copy_function = os.link
else:
    copy_function = shutil.copy2

# cache/ is content addressed and is the whole 34 GB, so it is linked and never
# costs disk. data/ is mutable runtime state and the launcher rewrites files in
# place, which would break the link and write through to the seed, so it is
# copied instead: it is only about 10 MB.
for kind, fn in (('cache', copy_function), ('data', shutil.copy2)):
    shutil.copytree(seed / kind, cwd / kind, copy_function=fn)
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
expected_play = {k:v for k,v in env.items() if k not in ('LARP_PRELOAD', 'LARP_NIGHTDRIVE_BACKGROUND_PREP')}
assert expected_play['LARP_PREWARM_LIST_ONLY'] == '1'
if early_queue:
    expected_play['LARP_NIGHTDRIVE_EARLY_PLAY_QUEUE'] = '1'
if 'LARP_NO_MODS' not in env2:
    expected_play.pop('LARP_NO_MODS', None)
if vise_bundle:
    assert env['VISE_XINPUT_NO_BOOTSTRAP'] == '1' and 'VISE_XINPUT_NO_BOOTSTRAP' not in env2
    expected_play.pop('VISE_XINPUT_NO_BOOTSTRAP', None)
assert play == warm and cwd == cwd2 and expected_play == env2
log = scratch / 'play.log'
with log.open('wb') as sink, sp.Popen(play, cwd=cwd, env=env2, stdout=sink, stderr=sp.STDOUT, stdin=sp.DEVNULL) as proc:
    start = time.monotonic()
    input_released = False
    startup_drained = False
    requested_stop = False
    try:
        with log.open('rb') as read:
            tail = b''
            while proc.poll() is None and time.monotonic() - start < 420:
                chunk = tail + read.read()
                # Upstream can release input while thousands of startup PSOs
                # are still pending. Wait for both milestones before closing.
                input_released |= b'the title gets its input' in chunk
                startup_drained |= b'pipelines: every queued one is made,' in chunk
                if input_released and startup_drained:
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
    print(f'menu_input_released={input_released} startup_queue_drained={startup_drained} requested_stop={requested_stop} exit={proc.wait()} elapsed={time.monotonic()-start:.1f}', flush=True)
    if not (input_released and startup_drained) or (proc.returncode and not requested_stop):
        raise SystemExit(1)

if vise_bundle:
    # The proxy writes beside the actual larp.exe, not in the session folder.
    # A successful menu alone does not establish that the extender attached.
    runtime = Path(xml.parse(scratch / 'play.xml').getroot().attrib['exe']).parent
    vise_log = runtime / 'vise.log'
    if not vise_log.is_file():
        raise SystemExit('VISE did not write its runtime log: ' + str(vise_log))
    shutil.copy2(vise_log, scratch / 'vise.log')
    attached = 'matched target image:' in vise_log.read_text(errors='replace').lower()
    print('vise_target_matched=' + str(attached), flush=True)
    if not attached:
        raise SystemExit('VISE did not match the title image; see ' + str(scratch / 'vise.log'))
