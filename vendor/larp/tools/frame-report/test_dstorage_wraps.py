import textwrap
import unittest

from test_dstorage_waits import parse, request, spread, waits


class DstorageWrapTests(unittest.TestCase):
    def records(self, micros=False, duration="5.0"):
        lines = [request(6, duration), waits(6, spread(8, 24, 50, 7, 7),
                                              spread(2, 8, 8, 7, 7))]
        return [s.replace("06Z", "06.123456Z") for s in lines] if micros else lines

    def test_wrapped_headers_and_fields_match_unwrapped_records(self):
        for micros in (False, True):
            logs = self.records(micros)
            expected = parse(logs)
            self.assertEqual(expected["status"], "sampled_only")
            for width in range(79, 161):
                for hard in (False, True):
                    with self.subTest(micros=micros, width=width, hard=hard):
                        chunks = [chunk for line in logs for chunk in (
                            [line[i:i + width] for i in range(0, len(line), width)]
                            if hard else textwrap.wrap(line, width=width))]
                        self.assertEqual(parse(chunks), expected)

    def test_zero_rounded_interval_is_valid_not_a_parse_error(self):
        got = parse(self.records(duration="0.0"))
        self.assertEqual(got["status"], "sampled_only")
        self.assertEqual(got["selected_windows"], 1)
        self.assertEqual(got["invalid_records"], 0)
        self.assertEqual(got["windows"][0]["reported_interval_seconds"], 0.0)

    def test_zero_rounding_margin_at_capture_boundary(self):
        rows = [request(0, "0.0"), waits(0, "none"), request(1, "0.0"), waits(1, "none")]
        got = parse(rows)
        self.assertEqual(got["status"], "sampled_only")
        self.assertEqual(got["selected_windows"], 1)
        self.assertEqual(got["boundary_windows_excluded"], 1)
        self.assertEqual(got["invalid_records"], 0)

    def test_malformed_interval_is_still_incomplete(self):
        got = parse(self.records(duration="zero"))
        self.assertEqual(got["status"], "incomplete")
        self.assertEqual(got["selected_windows"], 0)
        self.assertGreater(got["invalid_records"], 0)
