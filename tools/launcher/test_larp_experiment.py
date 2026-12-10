import io
from pathlib import Path
import struct
import tempfile
import unittest

from larp_catalog import convert, recipe, records, word
from larp_experiment import complete_warm


class LarpCatalogTests(unittest.TestCase):
    def test_compute_recipe(self):
        digest = bytes(range(32))
        source = bytes(16) + b'\x01\x05' + digest + b'\0'
        self.assertEqual(recipe(source, {digest}), (0, b'\x01\x05\x07\x06\x05\x04\x03\x02\x01\0\0'))
        with self.assertRaisesRegex(ValueError, 'Missing shader'):
            recipe(source, set())
        with self.assertRaisesRegex(ValueError, 'Unexpected'):
            recipe(source + b'\0', {digest})

    def test_graphics_state_structure(self):
        digest = bytes(range(32))
        state = (b'\1' + struct.pack('<ff', 0.5, 1.0) + word(0) * 82 + word(0xFFFF)
                 + struct.pack('<9I', 3, 2, 0, 0xFFFFFFFD, 1, 0, 0, 0, 0)
                 + word(1) * 4 + word(9) + word(16) + word(2) * 8
                 + struct.pack('<11I', 0, 3, 2, 28, 10, 0, 0, 0, 0, 0, 0)
                 + struct.pack('<3I', 45, 1, 0)
                 + b'\x01\x08POSITION' + struct.pack('<6I', 0, 6, 0, 0, 0, 0))
        flag, entry = recipe(bytes(16) + b'\x01\x00' + digest + b'\1' + state, {digest})
        self.assertEqual(flag, 1)
        stream = io.BytesIO(entry[11:])
        fields = {}
        while header := stream.read(8):
            kind, size = struct.unpack('<II', header)
            fields[kind] = stream.read(size)
        self.assertEqual(struct.unpack('<4Iff5I', fields[10]), (3, 2, 0, 0xFFFFFFFD, 0.5, 1.0, 1, 0, 0, 0, 0))
        self.assertEqual(fields[21][16:20], b'\x09\x10\0\0')
        self.assertEqual(fields[21][-4:], word(1))
        self.assertEqual(fields[15], struct.pack('<9I', 28, 10, 0, 0, 0, 0, 0, 0, 2))
        self.assertEqual(fields[12][:16], word(1) + word(8) + b'POSITION')

    def test_conversion_is_atomic_and_does_not_overwrite(self):
        digest = bytes(range(32))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source, output = root / 'source', root / 'output'
            source.mkdir()
            containers = b'\x05' + digest + word(4) + b'DXBC'
            (source / 'known-shaders.bin').write_bytes(containers)
            seed = bytes(16) + b'\x01\x05' + digest + b'\0'
            (source / 'early-pipelines.txt').write_text(bytes(16).hex() + '\n')
            log = source / 'known-pipelines.bin'
            log.write_bytes(word(len(seed)) + seed[:-1])
            with self.assertRaisesRegex(ValueError, 'truncated record'):
                convert(source, output)
            self.assertFalse(output.exists())
            unselected = bytes([5]) * 16 + seed[16:]
            log.write_bytes(word(len(seed)) + seed + word(len(unselected)) + unselected)
            self.assertEqual(convert(source, output), (1, 1, 0))
            self.assertEqual((output / 'created-shaders.bin').read_bytes(), b'VICPSHD1' + word(4) + b'DXBC')
            with (output / 'created-pipelines.bin').open('rb') as file:
                self.assertEqual(file.read(8), b'VICPSOS1')
                self.assertEqual([x[1] for x in records(file, 4, 100)], [bytes(recipe(seed, {digest})[1])])
            with self.assertRaisesRegex(ValueError, 'already exists'):
                convert(source, output)
            self.assertEqual((source / 'known-shaders.bin').read_bytes(), containers)
            self.assertEqual(convert(source, root / 'full', used=False), (1, 2, 0))

    def test_warm_completion_requires_work_and_empty_writer(self):
        prefix = 'pipelines: preload done, leaving'
        self.assertTrue(complete_warm(prefix + ' \x1b[3mmade\x1b[0m=88770 blobs_not_written=0'))
        self.assertFalse(complete_warm(prefix + ' made=0 blobs_not_written=0'))
        self.assertFalse(complete_warm(prefix + ' made=88770 blobs_not_written=1'))
        self.assertFalse(complete_warm('pipelines: every queued one is made, the title gets its input'))
        done = prefix + ' made=4688 blobs_not_written=0'
        self.assertFalse(complete_warm(done, require_list_only=True))
        self.assertTrue(complete_warm('pipelines: prewarming only the imported list\n' + done, require_list_only=True))


if __name__ == '__main__':
    unittest.main()
