import unittest

from stream_pressure import parse, summarize, utc, when


def line(seq, us, refused, pages=0, at_us=0):
    return (f"INFO larp_gpu::pager::pressure: stream sample: seq={seq} at_us={at_us} present_us={us} "
            f"pool_bytes=88 budget_bytes=100 level=3 budget_refused={refused} "
            f"other_refused=0 maps=4 released_bytes=65536 streak=18 partial_pages={pages} free_slots=-1")


def groups(samples, **options):
    rows = parse(line(seq, us, refused) for seq, us, refused in samples)
    return summarize(rows, **options)["groups"]


class PressureTests(unittest.TestCase):
    def test_an_unknown_space_is_not_an_empty_one(self):
        rows = list(parse(["unrelated", line(1, 50000, 0, 0), line(2, 84000, 80, -1)]))
        self.assertEqual([row["partial_pages"] for row in rows], [0, None])
        slow = summarize(rows)["groups"]["slow"]
        self.assertEqual((slow["presents"], slow["budget_refused"], slow["unavailable_space"]), (1, 80, 1))

    def test_a_steady_stream_of_refusals_favours_no_group(self):
        # One refusal every 20 ms, whatever the present's length.
        samples = [(i, 80000, 4) if i % 10 == 0 else (i, 20000, 1) for i in range(1, 41)]
        rates = {name: g["refusals_per_ms"] for name, g in groups(samples).items()}
        self.assertEqual(rates, dict(slow=0.05, before_slow=0.05, after_slow=0.05, other=0.05))

    def test_a_burst_ahead_of_a_slow_present_shows_there(self):
        samples = [(1, 20000, 0), (2, 20000, 40), (3, 80000, 0), (4, 20000, 0), (5, 20000, 0)]
        found = groups(samples, near=1)
        self.assertEqual({name: g["budget_refused"] for name, g in found.items()},
                         dict(slow=0, before_slow=40, after_slow=0, other=0))
        self.assertEqual(found["before_slow"]["refusals_per_ms"], 2)

    def test_presents_across_a_gap_are_not_neighbours(self):
        rows = list(parse([line(1, 20000, 7), line(4, 80000, 0), line(1, 20000, 5)]))
        summary = summarize(rows)
        self.assertEqual(summary["missing_samples"], 2)
        self.assertEqual(summary["groups"]["other"]["budget_refused"], 12)
        self.assertEqual(summary["groups"]["before_slow"]["refusals_per_ms"], None)

    def test_times_match_the_logs(self):
        text = "2026-12-27T07:00:45.111000Z"
        self.assertEqual(utc(when(text)), text)
        self.assertEqual(when("2026-12-27T07:00:45.111"), when(text))
        self.assertEqual(when("1970-01-01T00:00:01Z"), 1_000_000)

    def test_incomplete_sample_is_not_quiet(self):
        with self.assertRaises(ValueError):
            list(parse(["stream sample: present_us=20000"]))
