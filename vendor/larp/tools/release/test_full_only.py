import io
import unittest
import zipfile

from full_only import migration, package


class FullOnlyTests(unittest.TestCase):
    def overlay(self, linux, extra=()):
        readme = b"UPDATING\r\n--------\r\nTry the UPDATE zip.\r\n\r\nNOTES\r\n-----\r\nKeep me.\r\n"
        files = {
            "Larp/bin/larp.exe": b"new",
            "Larp/BUILD.txt": b"build",
            "Larp/README.txt": readme,
            "Larp/options.ini": b"frame_rate = 60\r\nfsr_fg_version = default\r\n",
        }
        if linux:
            files.update({
                "Larp/larpcity-launcher": b"launcher",
                "Larp/linux/run.sh": b"script",
                "Larp/linux/launch.ini": b"; LARP_HDR = 0\n",
                "Larp/README-LINUX.txt": readme,
            })
        else:
            files.update({
                "Larp/larpcity-launcher.exe": b"launcher",
                "Larp/bin/update-from-old-folder.ps1": (
                    b"if (Test-Path -LiteralPath $o) {\r\n"
                    b"$mine = Join-Path $here 'options.ini'\r\n"
                    b"Copy-Item -LiteralPath $o -Destination (Join-Path $here 'options.ini') -Force\r\n}"
                ),
            })
        original, result = io.BytesIO(), io.BytesIO()
        with zipfile.ZipFile(original, "w") as z:
            for name, data in [*files.items(), *extra]:
                item = zipfile.ZipInfo(name)
                item.create_system = 3
                item.external_attr = 0o100755 << 16
                z.writestr(item, data)
        with zipfile.ZipFile(original) as source, zipfile.ZipFile(result, "w") as target:
            package(source, target, linux)
        with zipfile.ZipFile(result) as z:
            archive = {n: z.read(n) for n in z.namelist()}
            if linux:
                for name in ["Larp/linux/run.sh", "Larp/larpcity-launcher"]:
                    self.assertEqual(z.getinfo(name).external_attr >> 16, 0o100755)
                    self.assertEqual(z.getinfo(name).create_system, 3)

        own = {"Larp/options.ini": b"frame_rate = 40", "Larp/data/save": b"mine"}
        if linux:
            own["Larp/linux/launch.ini"] = b"LARP_HDR = 1"
        # Ordinary extraction replaces all matching names, without launcher filters.
        installed = {"Larp/bin/larp.exe": b"old", **own, **archive}
        self.assertEqual(installed["Larp/bin/larp.exe"], b"new")
        for name, value in own.items():
            self.assertEqual(installed[name], value)
        self.assertEqual(archive["Larp/options.example.ini"], files["Larp/options.ini"])
        for name in [n for n in files if n.startswith("Larp/README")]:
            for words in [b"Switch to", b"FULL", b"Keep me.\r\n"]:
                self.assertIn(words, archive[name])
            self.assertNotIn(b"UPDATE", archive[name])
        return archive

    def test_windows_overlay_and_migration(self):
        helper = self.overlay(False)["Larp/bin/update-from-old-folder.ps1"]
        self.assertIn(b"$mine = Join-Path $here 'options.example.ini'", helper)
        self.assertIn(b"[IO.File]::Copy($o, (Join-Path $here 'options.ini'), $false)", helper)
        self.assertEqual(migration(helper), helper)

    def test_linux_overlay_keeps_both_settings_files(self):
        self.assertEqual(self.overlay(True)["Larp/linux/launch.example.ini"], b"; LARP_HDR = 0\n")

    def test_rejects_player_paths_and_colliding_examples(self):
        for name in ["OPTIONS.INI", "options.example.ini", "data/save", "user.env", "linux/Launch.ini"]:
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "duplicate or player path"):
                self.overlay(False, [("Larp/" + name, b"overwrite")])


if __name__ == "__main__":
    unittest.main()
