"""Import private Night Drive pipeline recipes into larp 19d6bdbc, not host blobs."""

import argparse
from pathlib import Path
import struct
import tempfile


def word(n):
    return struct.pack('<I', n)


class Reader:
    def __init__(self, data):
        self.data = memoryview(data)
        self.pos = 0

    def take(self, size):
        stop = self.pos + size
        if stop > len(self.data):
            raise ValueError('Truncated pipeline catalog record')
        result = self.data[self.pos:stop]
        self.pos = stop
        return result

    def u32(self):
        return struct.unpack('<I', self.take(4))[0]

    def remaining(self):
        return len(self.data) - self.pos


def subobject(kind, data):
    return word(kind) + word(len(data)) + data


def graphics(reader):
    bounds = reader.take(1)[0]
    if bounds > 1:
        raise ValueError('Invalid depth bounds flag')
    clamp_and_slope = bytes(reader.take(8))
    blend = reader.take(82 * 4)
    # The tenth word of each RT blend descriptor is its byte mask plus padding.
    if any(struct.unpack_from('<I', blend, (11 + 10 * i) * 4)[0] > 255 for i in range(8)):
        raise ValueError('Invalid blend write mask')
    sample_mask = reader.take(4)
    raster = bytes(reader.take(16)) + clamp_and_slope + bytes(reader.take(20))
    depth = bytes(reader.take(16))
    read, write = reader.u32(), reader.u32()
    if max(read, write) > 255:
        raise ValueError('Invalid stencil mask')
    depth += bytes((read, write, 0, 0)) + bytes(reader.take(32)) + word(bounds)
    strip, topology, target_count = (bytes(reader.take(4)) for _ in range(3))
    if struct.unpack('<I', target_count)[0] > 8:
        raise ValueError('Invalid render target count')
    targets = bytes(reader.take(32)) + target_count
    depth_format, samples = reader.take(4), reader.take(8)
    count = reader.take(1)[0]
    layout = bytearray(word(count))
    for _ in range(count):
        size = reader.take(1)[0]
        name = bytes(reader.take(size))
        if not name or b'\0' in name:
            raise ValueError('Invalid input semantic')
        layout.extend(word(size) + name)
        layout.extend(reader.take(24))
    return b''.join(subobject(k, bytes(v)) for k, v in (
        (8, blend), (9, sample_mask), (10, raster), (21, depth),
        (13, strip), (14, topology), (15, targets), (16, depth_format),
        (17, samples), (12, layout),
    ))


def recipe(data, shaders):
    reader = Reader(data)
    reader.take(16)  # larp recomputes its own pipeline key.
    count = reader.take(1)[0]
    if not 1 <= count <= 8:
        raise ValueError('Invalid shader stage count')
    entries = bytearray([count])
    stages = set()
    for _ in range(count):
        stage = reader.take(1)[0]
        digest = bytes(reader.take(32))
        if stage >= 8 or stage in stages or digest not in shaders:
            raise ValueError('Missing shader or invalid pipeline stage')
        stages.add(stage)
        entries.extend(bytes([stage]) + digest[:8][::-1])
    flag = reader.take(1)[0]
    if flag == 1:
        if 5 in stages:
            raise ValueError('Compute stage in graphics pipeline')
        entries.extend(b'\1' + graphics(reader))
    elif flag == 0 and stages == {5}:
        entries.append(0)
    else:
        raise ValueError('Invalid graphics flag or stages')
    if reader.remaining():
        raise ValueError('Unexpected pipeline recipe data')
    return flag, entries


def records(file, header_size, limit):
    while header := file.read(header_size):
        if len(header) != header_size:
            raise ValueError(f'{file.name}: truncated record header')
        size = struct.unpack('<I', header[-4:])[0]
        if not 0 < size <= limit:
            raise ValueError(f'{file.name}: invalid record length {size}')
        body = file.read(size)
        if len(body) != size:
            raise ValueError(f'{file.name}: truncated record')
        yield header, body


def convert(source, output, *, used=True, slow=False):
    """Write into a fresh folder only. The private source cache is read-only."""
    if source == output or output in source.parents or source in output.parents:
        raise ValueError('Use a separate pipeline cache for larp')
    if output.exists():
        raise ValueError(f'Output already exists: {output}')
    # Night Drive's default `warm --used` selects early-use keys, not
    # every pipeline the title created. Its driver-specific marks don't apply here.
    early = None
    if used:
        early = {bytes.fromhex(key) for key in (source / 'early-pipelines.txt').read_text().splitlines() if key}
        if not early or any(len(key) != 16 for key in early):
            raise ValueError('Missing or invalid early-use pipeline keys')
        if slow:
            slow_keys = {bytes.fromhex(line.split()[0]) for line in
                         (source / 'slow-pipelines.txt').read_text().splitlines() if line.strip()}
            if any(len(key) != 16 for key in slow_keys):
                raise ValueError('Invalid slow pipeline keys')
            early |= slow_keys
    output.parent.mkdir(parents=True, exist_ok=True)
    shaders = set()
    short_keys = set()
    counts = [0, 0]
    # Publish the catalog only once both files have been validated and written.
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        staged = Path(temp) / 'catalog'
        staged.mkdir()
        with (source / 'known-shaders.bin').open('rb') as original, (staged / 'created-shaders.bin').open('wb') as converted:
            converted.write(b'VICPSHD1')
            for header, body in records(original, 37, 64 << 20):
                digest = header[1:33]
                if digest in shaders:
                    continue
                if digest[:8] in short_keys:
                    raise ValueError('Shader hash collision in larp catalog')
                shaders.add(digest)
                short_keys.add(digest[:8])
                converted.write(header[-4:])
                converted.write(body)
        with (source / 'known-pipelines.bin').open('rb') as original, (staged / 'created-pipelines.bin').open('wb') as converted:
            converted.write(b'VICPSOS1')
            for _, body in records(original, 4, 128 << 10):
                if early is not None and body[:16] not in early:
                    continue
                kind, entry = recipe(body, shaders)
                counts[kind] += 1
                converted.write(word(len(entry)))
                converted.write(entry)
        if not sum(counts):
            raise ValueError('No pipeline recipes in source catalog')
        staged.rename(output)
    return len(shaders), *counts


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('output', type=Path)
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument('--all', action='store_true', help='Import every created pipeline instead of the early-use shortlist')
    scope.add_argument('--slow', action='store_true', help='Include recorded slow pipelines alongside early-use pipelines')
    args = parser.parse_args()
    try:
        shaders, compute, graphics_count = convert(args.source.resolve(), args.output.resolve(), used=not args.all, slow=args.slow)
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
    print(f'Imported {shaders} shader containers, {compute} compute recipes, {graphics_count} graphics recipes')
