"""Run Night Drive's isolated larp renderer experiment on Windows."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def plan(args):
    runtime, title, session = (p.resolve(strict=True) for p in (args.runtime, args.title, args.session))
    for path in (session, *session.parents):
        if (path / '.git').exists():
            raise ValueError('Use a session outside the repository')
    replacements = runtime.parent / 'shader-replace'
    if not any(replacements.glob('*.dxil')):
        raise ValueError('Put the matching larp shader-replace folder beside larp.exe')
    dlss = runtime.parent / 'dlss'
    if args.scale != 'off' and not (dlss / 'nvngx_dlss.dll').is_file():
        raise ValueError('DLSS requires the NVIDIA model in the runtime dlss folder')
    cache = session / 'cache'
    pipelines = cache / 'pipelines'
    data = session / 'data'
    env = {key: value for key, value in os.environ.items()
           if not key.upper().startswith(('LARP_', 'VICTORY_'))}
    env.update(LARP_CACHE_DIR=str(cache), LARP_PIPELINE_CACHE_DIR=str(pipelines),
               LARP_GAME_DIR=str(title.parent), LARP_DATA_DIR=str(data),
               LARP_SHADER_REPLACE=str(replacements), LARP_LOG='info',
               LARP_DLSS_PATH=str(dlss), LARP_RESOLUTION=args.resolution,
               LARP_UPSCALER='off' if args.scale == 'off' else 'dlss',
               LARP_FRAME_GENERATION='off', LARP_SKIP_BINK='1', LARP_PREWARM_LIST_ONLY='1')
    if args.scale != 'off':
        env['LARP_UPSCALER_SCALE'] = args.scale
    executable = [str(runtime), 'run', str(title), '--console', 'series-x']
    if args.mode != 'bind':
        executable.append('--execute')
    return executable, session, pipelines, env


def complete_warm(text, require_list_only=False):
    return (not require_list_only or 'pipelines: prewarming only the imported list' in text) and any(
        int(made) > 0 and pending == '0' for made, pending in re.findall(
        r'pipelines: preload done, leaving.*?\bmade=(\d+)\b.*?\bblobs_not_written=(\d+)\b',
        re.sub(r'\x1b\[[0-?]*[ -/]*[@-~]', '', text)))


def signature(args, env):
    runtime = args.runtime.resolve()
    vendor_files = set(runtime.parent.glob('*.dll'))
    for directory in ('shader-replace', 'D3D12', 'dlss', 'fsr', 'dittosr', 'streamline'):
        vendor_files.update(p for p in (runtime.parent / directory).rglob('*') if p.is_file())
    vendor_files.add(runtime)
    return {
        'runtime': {p.relative_to(runtime.parent).as_posix(): digest(p) for p in sorted(vendor_files)},
        'title': digest(args.title),
        'settings': {k: v for k, v in env.items() if k.startswith('LARP_')},
    }


def run(command, session, env, log, timeout=None, observe=None):
    with log.open('wb') as sink:
        with subprocess.Popen(command, cwd=session, env=env, stdout=sink, stderr=subprocess.STDOUT,
                              stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NEW_PROCESS_GROUP) as child:
            try:
                if observe is None:
                    return child.wait(timeout=timeout)
                deadline = time.monotonic() + timeout if timeout is not None else None
                while child.poll() is None:
                    observe(child.pid)
                    left = deadline - time.monotonic() if deadline is not None else 0.1
                    if left <= 0:
                        raise subprocess.TimeoutExpired(command, timeout)
                    try:
                        return child.wait(timeout=min(left, 0.1))
                    except subprocess.TimeoutExpired:
                        pass
                return child.returncode
            except (subprocess.TimeoutExpired, KeyboardInterrupt):
                if child.poll() is None:
                    try:
                        child.send_signal(signal.CTRL_BREAK_EVENT)
                        child.wait(timeout=8)
                    except (OSError, subprocess.TimeoutExpired):
                        try:
                            subprocess.run(['taskkill', '/pid', str(child.pid), '/t', '/f'],
                                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                        finally:
                            if child.poll() is None:
                                child.kill()
                        child.wait()
                raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=('bind', 'warm', 'play'))
    parser.add_argument('--runtime', type=Path, required=True)
    parser.add_argument('--title', type=Path, required=True)
    parser.add_argument('--session', type=Path, required=True)
    parser.add_argument('--resolution', choices=('1080p', '1440p', '4k'), default='1440p')
    parser.add_argument('--scale', choices=('off', 'quality', 'balanced', 'performance', 'native'), default='quality')
    parser.add_argument('--timeout', type=int, help='Give automated game runs a wall-clock deadline in seconds')
    args = parser.parse_args()
    if args.mode == 'warm' and (args.timeout is None or args.timeout <= 0):
        parser.error('warm requires a positive --timeout')
    if args.timeout is not None and args.timeout <= 0:
        parser.error('--timeout must be positive')
    try:
        command, session, pipelines, env = plan(args)
        log = session / f'{args.mode}.log'
        print(f'larp {args.mode} log: {log}', flush=True)
        if args.mode == 'bind':
            return run(command, session, env, log, args.timeout)
        receipt = session / 'warm.json'
        expected = signature(args, env)
        if args.mode == 'play':
            if not receipt.is_file() or json.loads(receipt.read_text()) != expected:
                raise ValueError('Warm this runtime and session with the same options before Play')
            return run(command, session, env, log, args.timeout)
        if not all((pipelines / n).is_file() for n in ('created-shaders.bin', 'created-pipelines.bin')):
            raise ValueError('Import the larp pipeline catalogs before warming')
        receipt.unlink(missing_ok=True)
        env.update(LARP_PRELOAD='1', LARP_PRELOAD_FLUSH_S='300')
        code = run(command, session, env, log, args.timeout)
        if code != 0 or not complete_warm(log.read_text(errors='replace'), require_list_only=True):
            raise ValueError(f'larp did not report a completed non-empty warm (exit {code}); see {log}')
        receipt.write_text(json.dumps(expected, indent=2))
        return 0
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        print(f'{error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
