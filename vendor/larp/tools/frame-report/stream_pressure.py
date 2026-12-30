"""Relate optional pager samples to slow presents, as refusals per millisecond."""
import argparse
import csv
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import re

MARKER = "stream sample:"
FIELDS = ("seq", "at_us", "present_us", "pool_bytes", "budget_bytes", "level", "budget_refused",
          "other_refused", "maps", "released_bytes", "streak", "partial_pages", "free_slots")
EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)


def utc(at_us):
    """The time as play.log writes it, so rows can be found beside its lines."""
    return (EPOCH + timedelta(microseconds=at_us)).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def when(text):
    """A UTC time from the command line, in microseconds since the epoch."""
    time = datetime.fromisoformat(text.replace("Z", "+00:00"))
    if time.tzinfo is None:
        time = time.replace(tzinfo=timezone.utc)
    return (time - EPOCH) // timedelta(microseconds=1)


def parse(lines):
    for number, line in enumerate(lines, 1):
        if MARKER not in line:
            continue
        fields = dict(re.findall(r"\b(\w+)=(-?\d+)\b", line.split(MARKER, 1)[1]))
        if not all(key in fields for key in FIELDS):
            raise ValueError(f"incomplete stream sample on line {number}")
        row = {key: int(fields[key]) for key in FIELDS}
        for key in ("partial_pages", "free_slots"):
            if row[key] == -1:
                row[key] = None
        yield row


def spells(rows):
    """Splits rows where samples are missing or the count began again."""
    spell = []
    for row in rows:
        if spell and row["seq"] != spell[-1]["seq"] + 1:
            yield spell
            spell = []
        spell.append(row)
    if spell:
        yield spell


def group(rows):
    present_us = sum(row["present_us"] for row in rows)
    refused = sum(row["budget_refused"] + row["other_refused"] for row in rows)
    return dict(
        presents=len(rows),
        present_ms=present_us / 1000,
        longest_us=max((row["present_us"] for row in rows), default=0),
        budget_refused=sum(row["budget_refused"] for row in rows),
        other_refused=sum(row["other_refused"] for row in rows),
        refusals_per_ms=refused * 1000 / present_us if present_us else None,
        maps=sum(row["maps"] for row in rows),
        released_bytes=sum(row["released_bytes"] for row in rows),
        max_streak=max((row["streak"] for row in rows), default=0),
        unavailable_space=sum(row["partial_pages"] is None for row in rows),
    )


def summarize(rows, slow_us=50000, near=3):
    """Groups presents by their length, never by whether they had a refusal:
    a longer present has more time to collect one, whatever made it long."""
    rows = list(rows)
    groups = dict(slow=[], before_slow=[], after_slow=[], other=[])
    missing = 0
    last = None
    for spell in spells(rows):
        if last is not None and spell[0]["seq"] > last:
            missing += spell[0]["seq"] - last - 1
        last = spell[-1]["seq"]
        slow = [row["present_us"] > slow_us for row in spell]
        for i, row in enumerate(spell):
            if slow[i]:
                groups["slow"].append(row)
                continue
            before = any(slow[i + 1:i + 1 + near])
            after = any(slow[max(0, i - near):i])
            if before:
                groups["before_slow"].append(row)
            if after:
                groups["after_slow"].append(row)
            if not (before or after):
                groups["other"].append(row)
    return dict(
        slow_us=slow_us,
        near=near,
        missing_samples=missing,
        first=utc(rows[0]["at_us"]) if rows else None,
        last=utc(rows[-1]["at_us"]) if rows else None,
        groups={name: group(members) for name, members in groups.items()},
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--csv", type=Path, help="new file for individual samples in log order")
    parser.add_argument("--from", dest="start", type=when, metavar="UTC", help="leave out samples before this time")
    parser.add_argument("--to", dest="end", type=when, metavar="UTC", help="leave out samples after this time")
    parser.add_argument("--slow-ms", type=float, default=50, help="a present longer than this is slow (default 50)")
    parser.add_argument("--near", type=int, default=3, help="presents each side of a slow one to compare (default 3)")
    args = parser.parse_args()
    with args.log.open(encoding="utf-8", errors="replace") as log:
        rows = list(parse(log))
    if not rows:
        parser.error("no stream samples; use a diagnostics build with LARP_STREAM_SAMPLES=1")
    rows = [row for row in rows if (args.start is None or row["at_us"] >= args.start)
            and (args.end is None or row["at_us"] <= args.end)]
    if not rows:
        parser.error("no stream samples between --from and --to")
    if args.csv:
        with args.csv.open("x", encoding="utf-8", newline="") as out:
            writer = csv.DictWriter(out, fieldnames=("utc", *FIELDS))
            writer.writeheader()
            writer.writerows(dict(row, utc=utc(row["at_us"])) for row in rows)
    print(json.dumps(summarize(rows, args.slow_ms * 1000, args.near), indent=2))


if __name__ == "__main__":
    main()
