"""Build a vendor-free Night Drive ZIP and its corresponding source ZIP."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile


REPO = Path(__file__).resolve().parents[2]


def git(*args):
    return subprocess.check_output(['git', *args], cwd=REPO).decode().strip()


def sha(path):
    with path.open('rb') as file:
        return hashlib.file_digest(file, 'sha256').hexdigest().upper()


def check_local_paths(archive_path, roots):
    needles = set()
    for root in roots:
        if not root:
            continue
        for separator in ('/', '\\', '\\\\'):
            value = str(root).replace('\\', '/').rstrip('/').replace('/', separator).casefold()
            if value:
                needles.update(value.encode(encoding) for encoding in ('utf-8', 'utf-16le'))
    with ZipFile(archive_path) as archive:
        for entry in archive.infolist():
            if entry.is_dir():
                continue
            data = archive.read(entry).lower()
            if any(needle in data for needle in needles):
                raise ValueError(f'{archive_path.name}: local path found in {entry.filename}')


def package(binaries, output, build_roots=()):
    source_output = output.with_name(output.stem + '-source.zip')
    if output.suffix != '.zip' or output.exists() or source_output.exists():
        raise ValueError('Choose a new .zip path; neither release file may already exist')
    if git('status', '--porcelain', '--untracked-files=all'):
        raise ValueError('Commit the release source before packaging')
    revision = git('rev-parse', 'HEAD')
    launcher = REPO / 'tools/launcher'
    store = (launcher / 'RuntimeStore.cs').read_text(encoding='utf-8')
    pins = {name: digest for digest, name in re.findall(r'"([A-F0-9]{64}) ([^"\n]+)"', store)}
    pins['victory.exe'] = re.search(r'const string Pin="([A-F0-9]{64})"', (launcher / 'Engine.cs').read_text(encoding='utf-8-sig'))[1]
    if set(pins) != {'victory.exe', 'victory-dstorage-bridge.dll', 'bindings.ini', 'LICENSE-Victory.txt'}:
        raise ValueError('Unexpected runtime payload; review the release allowlist')
    with tempfile.TemporaryDirectory(prefix='nightdrive-release-', dir=output.parent) as temporary:
        stage = Path(temporary)
        payload = stage / 'payload'
        runtime = payload / 'runtime'
        runtime.mkdir(parents=True)
        for name, digest in pins.items():
            supplied = {'bindings.ini': REPO / 'bindings.ini', 'LICENSE-Victory.txt': REPO / 'LICENSE'}.get(name, binaries / name)
            shutil.copyfile(supplied, runtime / name)
            if sha(runtime / name) != digest:
                raise ValueError(f'{name} does not match the release pin')
        subprocess.run(['pwsh', '-NoProfile', '-File', str(launcher / 'Build.ps1'), '-Output', str(payload)], cwd=REPO, check=True)
        shutil.copyfile(launcher / 'README.md', payload / 'README.md')
        allocator = REPO / 'crates/victory-gpu/d3d12ma'
        (payload / 'LICENSE-D3D12MA.txt').write_bytes(
            (allocator / 'LICENSE.txt').read_bytes() + bytes([10]) + (allocator / 'NOTICES.txt').read_bytes())
        subprocess.run(['git', 'archive', '--format=zip', '--prefix=NightDrive-source/', '-o', str(stage / 'source.zip'), revision], cwd=REPO, check=True)
        (payload / 'SOURCE.txt').write_text(
            f'Exact release source snapshot: {revision}\n'
            f'Corresponding source archive: {source_output.name}\n'
            f'SHA-256: {sha(stage / "source.zip")}\n'
            'Build instructions and upstream lineage: docs/release-packaging.md in that archive.\n', encoding='utf-8')
        files = sorted(p for p in payload.rglob('*') if p.is_file())
        allowed = {'VictoryLauncher.exe', 'README.md', 'defaults.ini', 'SOURCE.txt', 'LICENSE-D3D12MA.txt'} | {'runtime/' + name for name in pins}
        if {p.relative_to(payload).as_posix() for p in files} != allowed:
            raise ValueError('Package contents do not match the release allowlist')
        checksums = payload / 'SHA256SUMS.txt'
        checksums.write_text(''.join(f'{sha(p)}  {p.relative_to(payload).as_posix()}\n' for p in files), encoding='utf-8')
        with ZipFile(stage / 'launcher.zip', 'x', ZIP_DEFLATED) as archive:
            for path in files + [checksums]:
                archive.write(path, path.relative_to(payload).as_posix())
        for path in ['launcher.zip', 'source.zip']:
            with ZipFile(stage / path) as archive:
                if archive.testzip() is not None:
                    raise ValueError(f'Corrupt archive: {path}')
            check_local_paths(stage / path, [REPO, Path.home(), os.environ.get('CARGO_HOME'), *build_roots])
        (stage / 'source.zip').rename(source_output)
        (stage / 'launcher.zip').rename(output)
    print(output, sha(output))
    print(source_output, sha(source_output))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binaries', type=Path, required=True, help='Folder containing the two pinned Night Drive binaries')
    parser.add_argument('--output', type=Path, required=True, help='Path for the new launcher ZIP; source is emitted beside it')
    parser.add_argument('--build-root', action='append', default=[], help='Additional local path prefix to reject inside either ZIP; repeat for separate build roots')
    args = parser.parse_args()
    package(args.binaries.resolve(), args.output.resolve(), args.build_root)
