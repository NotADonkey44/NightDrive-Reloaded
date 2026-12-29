import unittest

import frame_report


TARGET = "DEBUG larp_hle::modules::dstorage::stats::on:"


def line(second, text):
    return f"2026-01-01T00:00:{second:02}Z {TARGET} {text}"


def request(second, duration="5.0"):
    return line(second, f"dstorage requests, last {duration} s: 7 (1.1 MB of destination; file sources 7, memory 0), failed 0; by kind: plain 7 (1.1 MB)")


def spread(median, p99, worst, retained, seen):
    return f"median {median:.2f} ms, 99% {p99:.1f}, worst {worst:.1f} ({retained}/{seen} samples)"


def waits(second, queue, status="none", peak=12, refusals=0):
    return line(second, f"dstorage waits: in the queue {queue}; Submit to status entry {status}; queue now 4 waiting, 2 running, most waiting after a Submit {peak}; staging refusals {refusals}")


def parse(lines):
    monitor = frame_report.DstorageWaits(frame_report.timestamp("2026-01-01T00:00:00Z"),
                                         frame_report.timestamp("2026-01-01T00:00:30Z"))
    list(frame_report.windows(lines, dstorage=monitor))
    return monitor.summary()


class DstorageWaitTests(unittest.TestCase):
    def test_count_reservoir_samples_and_medians_of_windows_not_pooled_percentiles(self):
        heavy = spread(10, 200, 400, 32768, 100000)
        light = spread(30, 40, 100, 10, 10)
        lines = [
            request(4), waits(4, heavy),  # nominal start precedes capture
            request(6), waits(6, heavy, spread(8, 24, 50, 5, 5), peak=100, refusals=3),
            request(12), waits(12, light, "none", peak=20, refusals=1),
            request(18), waits(18, "none"),
            request(29), waits(30, heavy),  # report after capture end
        ]
        data = parse(lines)
        self.assertEqual(data["status"], "sampled_only")
        self.assertEqual(data["selected_windows"], 3)
        self.assertEqual(data["boundary_windows_excluded"], 2)
        self.assertEqual(data["queue"], dict(observed_windows=2, reservoir_windows=1,
            observations_retained=32778, observations_seen=100010,
            median_of_window_medians_ms=20.0, median_of_window_p99_ms=120.0,
            max_window_worst_ms=400.0))
        self.assertEqual(data["submit_to_status"]["observed_windows"], 1)
        self.assertEqual(data["peak_waiting_after_submit"], 100)
        self.assertEqual(data["staging_refusals"], 4)

    def test_incomplete_or_unbound_and_another_log_target_never_supply_metrics(self):
        forged = waits(6, spread(1, 2, 3, 5, 5)).replace(TARGET, "DEBUG another:")
        invalid = waits(12, spread(1, 2, 3, 6, 5))
        unbound = waits(18, spread(1, 2, 3, 5, 5)).split(" ", 1)[1]
        data = parse([request(6), forged, request(12), invalid, unbound, request(22)])
        self.assertEqual(data["status"], "incomplete")
        self.assertEqual(data["selected_windows"], 0)
        self.assertEqual(data["invalid_records"], 3)
        self.assertEqual(data["unbound_records"], 1)
        self.assertIsNone(data["queue"]["median_of_window_p99_ms"])
        self.assertIsNone(data["staging_refusals"])
        self.assertIsNone(parse([forged]))

    def test_ansi_wrapped_waiting_line_and_partial_boundary(self):
        raw = waits(6, spread(5, 10, 20, 2, 2), spread(4, 8, 16, 1, 1))
        first, rest = raw.split("; Submit", 1)
        first = "\x1b[34m" + first + ";\x1b[0m"
        data = parse([request(5), waits(5, "none"), request(6), first, "Submit" + rest])
        self.assertEqual(data["selected_windows"], 1)
        self.assertEqual(data["boundary_windows_excluded"], 1)
        self.assertEqual(data["queue"]["median_of_window_p99_ms"], 10)


    def test_cli_writes_dstorage_summary_only_with_matching_log_records(self):
        import json
        from pathlib import Path
        import subprocess
        import sys
        import tempfile

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log = root / "run.log"
            output = root / "summary"
            frame = ["2026-01-01T00:00:06Z times between presents over 100 frames: median 50, 95th percentile 55, longest 60",
                     "20 fps, 50 ms/frame, 300 draws/frame; dropped per frame: 0"]
            log.write_text("\n".join([request(6), waits(6, spread(8, 24, 50, 5, 5)), *frame]), encoding="utf-8")
            cmd = [sys.executable, frame_report.__file__, str(log), "2026-01-01T00:00:00Z",
                   "2026-01-01T00:00:30Z", str(output)]
            subprocess.run(cmd, check=True, capture_output=True)
            data = json.loads(output.with_suffix(".json").read_text(encoding="utf-8"))
            self.assertEqual(data["fps"], 20)
            self.assertEqual(data["dstorage_waits"]["queue"]["median_of_window_p99_ms"], 24)
            log.write_text("\n".join(frame), encoding="utf-8")
            cmd[-1] = str(root / "legacy")
            subprocess.run(cmd, check=True, capture_output=True)
            legacy = json.loads((root / "legacy.json").read_text(encoding="utf-8"))
            self.assertNotIn("dstorage_waits", legacy)

if __name__ == "__main__":
    unittest.main()
