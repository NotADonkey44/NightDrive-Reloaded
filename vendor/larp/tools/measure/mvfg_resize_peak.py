#!/usr/bin/env python3
"""Classify the private MVFG picture allocation-order fixture, not gameplay."""
import argparse
import ast
import json
import re
import sys
import unittest
from pathlib import Path

MIB = 1 << 20
LIMIT = 128 * MIB
FREE = 1 << 30
TOL = MIB
RAWS = 5
STAGES = (
    "legacy_baseline", "legacy_old", "legacy_overlap", "legacy_new", "legacy_final",
    "trim_old", "trim_refunded", "trim_new", "trim_final",
)
ROW = re.compile(
    r"^mvfg-resize stage=(\w+) sample=(\d+) tags=(\[[^]]+\]) "
    r"submissions=\(0, 0\) dxgi=(.*)$"
)
ADAPTER = re.compile(
    r"^mvfg-resize adapter=([0-9a-f]{8}:[0-9a-f]{8}) dedicated=(\d+) discrete=1 "
    r"allocation_limit=(\d+) old=(\d+) new=(\d+)$", re.MULTILINE,
)
TEST_NAME = "dlssfg::picture_resize_release_tests::incompatible_manual_picture_allocation_peak_on_hardware"
PASS = re.compile(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", re.MULTILINE)


def _ints(value, n):
    return (
        isinstance(value, list) and len(value) == n
        and all(type(v) is int and v >= 0 for v in value)
    )


def classify(text: str, stdout: str, exit_code: int) -> dict:
    data = {"status": "INCONCLUSIVE", "tag_peak": False}

    def reject(reason):
        return data | {"reason": reason}

    # With --nocapture the host GPU banner may appear before the trailing ok.
    lines = stdout.splitlines()
    selected = f"test {TEST_NAME} ... "
    named = sum(line.startswith(selected) for line in lines) == 1
    passed = selected + "ok" in lines or "ok" in lines
    if exit_code != 0 or len(PASS.findall(stdout)) != 1 or not named or not passed:
        return reject("fixture did not exit 0 with exactly one passing test")
    if "mvfg-resize INCONCLUSIVE:" in text:
        return reject("fixture preflight or admission unavailable")
    if text.count("mvfg-resize TAG_PEAK_OK;") != 1:
        return reject("missing or duplicate tag receipt")
    adapters = ADAPTER.findall(text)
    if len(adapters) != 1:
        return reject("unknown/discrete adapter receipt missing or duplicated")
    adapter, dedicated, cap, old, new = adapters[0]
    dedicated, cap, old, new = map(int, (dedicated, cap, old, new))
    if dedicated < FREE or cap != LIMIT or min(old, new) <= 0 or old + new > LIMIT:
        return reject("allocation bound or discrete capacity invalid")
    expected = dict(zip(STAGES, (0, old, old + new, new, 0, old, 0, new, 0)))
    rows = []
    for line in text.splitlines():
        if not line.startswith("mvfg-resize stage="):
            continue
        match = ROW.fullmatch(line)
        if not match:
            return reject("malformed row or nonzero submissions")
        stage, index, tag_text, raw = match.groups()
        try:
            tags = ast.literal_eval(tag_text)
            sample = ast.literal_eval(raw[5:-1]) if raw.startswith("Some(") and raw.endswith(")") else None
        except (ValueError, SyntaxError):
            return reject("malformed tag/DXGI sample")
        if not _ints(tags, 2):
            return reject("malformed tags")
        rows.append((stage, int(index), tags, sample))
    if [(r[0], r[1]) for r in rows] != [(s, i) for s in STAGES for i in range(RAWS)]:
        return reject("missing, duplicate or reordered samples")
    base = rows[0][2]
    if any(tags != [base[0] + expected[stage], base[1]] for stage, _, tags, _ in rows):
        return reject("unexpected FrameGen Card/Pc tag account")
    data |= {
        "tag_peak": True, "old_allocation_bytes": old, "new_allocation_bytes": new,
        "max_private_allocation_bytes": old + new, "raw_rows": len(rows),
        "adapter": adapter, "dedicated_bytes": dedicated,
    }
    samples = [r[3] for r in rows]
    if any(not isinstance(s, list) or len(s) != 2 or not all(_ints(g, 4) for g in s) for s in samples):
        return reject("DXGI missing or malformed")
    local_budget = [s[0][0] for s in samples]
    nonlocal_budget = [s[1][0] for s in samples]
    nonlocal_usage = [s[1][1] for s in samples]
    if not min(local_budget) or not min(nonlocal_budget):
        return reject("unknown DXGI budget")
    if len(set(local_budget)) != 1 or len(set(nonlocal_budget)) != 1:
        return reject("DXGI budget changed")
    if max(nonlocal_usage) - min(nonlocal_usage) > TOL:
        return reject("nonlocal usage varied by more than 1MiB")
    local = {stage: [r[3][0][1] for r in rows if r[0] == stage] for stage in STAGES}
    # All zero-allocation stages should return to the same process-local baseline.
    base_rows = [v for stage, vs in local.items() if not expected[stage] for v in vs]
    if max(base_rows) - min(base_rows) > TOL:
        return reject("local baseline/finals/refund drifted by more than 1MiB")
    if any(max(vs) - min(vs) > TOL for vs in local.values()):
        return reject("local stage drifted by more than 1MiB")
    if min(local_budget) - max(base_rows) < FREE:
        return reject("local headroom below 1GiB at baseline/refund")
    # Require private allocation deltas (not mere tag changes) and bounded
    # co-resident peak. A lazy backing or unrelated usage spike is inconclusive.
    for stage, vs in local.items():
        low = min(vs) - max(base_rows)
        high = max(vs) - min(base_rows)
        if low < expected[stage] - TOL or high > expected[stage] + TOL:
            return reject(f"local {stage} does not match allocation within 1MiB")
    # The legacy lower and optimized upper peaks use the widest admissible
    # baseline envelope. This can only understate the observed reduction.
    legacy_lower = min(local["legacy_overlap"]) - max(base_rows)
    trim_upper = max(local["trim_old"] + local["trim_new"]) - min(base_rows)
    gain = legacy_lower - trim_upper
    if gain <= TOL or gain > min(old, new) + TOL:
        return reject("no positive bounded sampled peak reduction")
    data |= {
        "status": "PHYSICAL_LOCAL_PEAK_REDUCTION_OBSERVED",
        "sampled_lower_bound_bytes": gain,
        "legacy_sampled_peak_lower_bytes": legacy_lower,
        "trim_sampled_peak_upper_bytes": trim_upper,
        "local_stage_ranges": {s: [min(vs), max(vs)] for s, vs in local.items()},
        "nonlocal_range": [min(nonlocal_usage), max(nonlocal_usage)],
        "local_budget_bytes": local_budget[0], "nonlocal_budget_bytes": nonlocal_budget[0],
        "reason": "private committed allocation order only; synthetic completion and pressure, no GPU dispatch/fence/provider/game",
    }
    return data


def synthetic():
    old, new = 28 * MIB, 56 * MIB
    expected = dict(zip(STAGES, (0, old, old + new, new, 0, old, 0, new, 0)))
    lines = [f"mvfg-resize adapter=12345678:abcdef00 dedicated={12 << 30} discrete=1 "
             f"allocation_limit={LIMIT} old={old} new={new}"]
    for stage, amount in expected.items():
        for i in range(RAWS):
            tags = [amount, 0]
            raw = [[10 << 30, 20 * MIB + amount, 0, 0], [20 << 30, 44 * MIB, 0, 0]]
            lines.append(f"mvfg-resize stage={stage} sample={i} tags={tags!r} submissions=(0, 0) dxgi=Some({raw!r})")
    lines.append("mvfg-resize TAG_PEAK_OK; allocation order only")
    return "\n".join(lines)


class TestClassifier(unittest.TestCase):
    stdout = f"test {TEST_NAME} ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;"
    def result(self, text=None, stdout=None, exit_code=0):
        return classify(synthetic() if text is None else text, self.stdout if stdout is None else stdout, exit_code)

    def test_complete(self):
        r = self.result()
        self.assertEqual(r["status"], "PHYSICAL_LOCAL_PEAK_REDUCTION_OBSERVED")
        self.assertEqual(r["sampled_lower_bound_bytes"], 28 * MIB)
        self.assertEqual(r["raw_rows"], 45)

    def test_exit_and_selector(self):
        for r in (self.result(exit_code=101), self.result(stdout=""), self.result(stdout=self.stdout * 2 + "\n" + self.stdout)):
            self.assertEqual(r["status"], "INCONCLUSIVE")

    def test_interleaved_host_banner(self):
        stdout = self.stdout.replace(f"test {TEST_NAME} ... ok", f"test {TEST_NAME} ... gpu NVIDIA\nok")
        self.assertEqual(self.result(stdout=stdout)["status"], "PHYSICAL_LOCAL_PEAK_REDUCTION_OBSERVED")
        self.assertEqual(self.result(stdout=stdout.replace("\nok", "\nFAILED"))["status"], "INCONCLUSIVE")
        self.assertEqual(self.result(stdout=stdout.replace(TEST_NAME, "wrong::name"))["status"], "INCONCLUSIVE")

    def test_wrong_selector(self):
        r = self.result(stdout=self.stdout.replace(TEST_NAME, "unrelated::test"))
        self.assertEqual(r["status"], "INCONCLUSIVE")

    def test_missing_duplicate_reordered(self):
        lines = synthetic().splitlines()
        for bad in (lines[:3] + lines[4:], lines[:3] + [lines[2]] + lines[3:], lines[:2] + [lines[3], lines[2]] + lines[4:]):
            self.assertEqual(self.result("\n".join(bad))["status"], "INCONCLUSIVE")

    def test_unknown_adapter_and_cap(self):
        for text in (synthetic().replace("discrete=1", "discrete=0"), synthetic().replace("old=29360128", f"old={LIMIT}")):
            self.assertEqual(self.result(text)["status"], "INCONCLUSIVE")

    def test_bad_tag_and_submissions(self):
        for text in (synthetic().replace("tags=[29360128, 0]", "tags=[0, 29360128]", 1), synthetic().replace("submissions=(0, 0)", "submissions=(1, 0)", 1)):
            self.assertEqual(self.result(text)["status"], "INCONCLUSIVE")

    def test_missing_dxgi_tag_only(self):
        lines = synthetic().splitlines()
        lines[2] = lines[2].split("dxgi=")[0] + "dxgi=None"
        r = self.result("\n".join(lines))
        self.assertTrue(r["tag_peak"])
        self.assertEqual(r["status"], "INCONCLUSIVE")

    def test_noise_and_budget_drift(self):
        for old, new in (("46137344", "48234496"), ("10737418240", "10737418241"), ("20971520", "23068672")):
            r = self.result(synthetic().replace(old, new, 1))
            self.assertEqual(r["status"], "INCONCLUSIVE")

    def test_deferred_backing_and_wrong_peak(self):
        for bad in (synthetic().replace(str(20 * MIB + 84 * MIB), str(20 * MIB)),
                    synthetic().replace(str(20 * MIB + 84 * MIB), str(20 * MIB + 132 * MIB))):
            self.assertEqual(self.result(bad)["status"], "INCONCLUSIVE")

    def test_no_headroom(self):
        self.assertEqual(self.result(synthetic().replace(str(10 << 30), str(512 * MIB)))["status"], "INCONCLUSIVE")

    def test_early_return(self):
        self.assertEqual(self.result(synthetic() + "\nmvfg-resize INCONCLUSIVE: preflight")["status"], "INCONCLUSIVE")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stderr", type=Path, nargs="?")
    parser.add_argument("--stdout", type=Path)
    parser.add_argument("--exit-code", type=int)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        suite = unittest.defaultTestLoader.loadTestsFromTestCase(TestClassifier)
        return 0 if unittest.TextTestRunner().run(suite).wasSuccessful() else 1
    if args.stderr is None or args.stdout is None or args.exit_code is None:
        parser.error("stderr, --stdout and recorded --exit-code are required")
    result = classify(args.stderr.read_text(encoding="utf-8"), args.stdout.read_text(encoding="utf-8"), args.exit_code)
    print(json.dumps(result, indent=2))
    return 0 if result["status"] == "PHYSICAL_LOCAL_PEAK_REDUCTION_OBSERVED" else 1


if __name__ == "__main__":
    sys.exit(main())
