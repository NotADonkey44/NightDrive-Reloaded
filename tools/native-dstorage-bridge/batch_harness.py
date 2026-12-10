"""Run with x64 Python and the built bridge + Microsoft runtime DLLs on an NVMe volume."""
import ctypes as c
from concurrent.futures import ThreadPoolExecutor
import msvcrt
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from threading import Barrier


class Read(c.Structure):
    _fields_ = [('file', c.c_void_p), ('output', c.c_void_p),
                ('offset', c.c_uint64), ('size', c.c_uint32)]


def main(directory):
    directory = Path(directory).resolve()
    with os.add_dll_directory(str(directory)):
        api = c.WinDLL(str(directory / 'victory-dstorage-bridge.dll'))
        api.victory_ds_open.argtypes = [c.c_void_p, c.POINTER(c.c_void_p)]
        api.victory_ds_close.argtypes = [c.c_void_p]
        api.victory_ds_close.restype = None
        api.victory_ds_read_batch.argtypes = [c.POINTER(Read), c.POINTER(c.c_int32), c.c_uint32, c.c_uint32]
        api.victory_ds_read_grouped.argtypes = [c.c_void_p, c.c_void_p, c.c_uint32, c.c_uint64, c.c_uint32]
        api.victory_ds_grouped_batches.restype = c.c_uint64
        api.victory_ds_grouped_reads.restype = c.c_uint64
        with TemporaryDirectory(dir=directory) as temp:
            paths = [Path(temp) / f'{i}.bin' for i in range(2)]
            data = [bytes((i * salt + i // 251) % 256 for i in range(65536)) for salt in (17, 29)]
            contexts = []
            try:
                for path, blob in zip(paths, data):
                    path.write_bytes(blob)
                    context = c.c_void_p()
                    with path.open('rb') as file:
                        hr = api.victory_ds_open(msvcrt.get_osfhandle(file.fileno()), c.byref(context))
                        assert hr >= 0, f'open {path}: HRESULT 0x{hr & 0xffffffff:08x}'
                    contexts.append(context)
                specs = [(0, 251, 4097), (1, len(data[1]) + 17, 1024), (1, 1821, 8193)]
                for priority in (0, 1, 2, 1):
                    buffers = [c.create_string_buffer(b'\xa5' * n, n) for _, _, n in specs]
                    reads = (Read * len(specs))(*(Read(contexts[i], c.addressof(buf), at, n)
                                                   for (i, at, n), buf in zip(specs, buffers)))
                    status = (c.c_int32 * len(specs))()
                    assert api.victory_ds_read_batch(reads, status, len(specs), priority) == 0
                    assert status[0] == status[2] == 0 and status[1] < 0, tuple(status)
                    for (i, at, n), buf, hr in zip(specs, buffers, status):
                        assert buf.raw == (data[i][at:at+n] if hr == 0 else b'\xa5' * n)
                    if priority == 1:
                        unchanged = bytes(buffers[0])
                        reads[0].size = (16 << 20) + 1
                        assert api.victory_ds_read_batch(reads, status, len(specs), priority) < 0
                        assert bytes(buffers[0]) == unchanged
                barrier = Barrier(8)

                def concurrent(index):
                    file_id = index % 2
                    barrier.wait()
                    for i in range(16):
                        at = (index * 31 + i * 511) % 50000
                        output = c.create_string_buffer(8193)
                        assert api.victory_ds_read_grouped(contexts[file_id], output, len(output), at, 1) == 0
                        assert output.raw == data[file_id][at:at + len(output)]

                with ThreadPoolExecutor(max_workers=8) as workers:
                    list(workers.map(concurrent, range(8)))
                submitted = api.victory_ds_grouped_batches()
                completed = api.victory_ds_grouped_reads()
                assert completed == 128 and 0 < submitted < completed, (submitted, completed)
                print(f'{completed} concurrent reads in {submitted} native submissions.')
            finally:
                for context in contexts:
                    api.victory_ds_close(context)
    print('Native batch byte parity, per-read EOF isolation, invalid size and queue reuse passed.')


if __name__ == '__main__':
    main(sys.argv[1])
