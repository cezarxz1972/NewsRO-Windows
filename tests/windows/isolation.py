"""What NewsRO.exe and its WebView2 processes changed on the machine, from a Process Monitor log.

    isolation.py filter <config.pmc>          a Process Monitor filter for only those programs
    isolation.py report <log.pml> <folder>    every change outside <folder>, then a verdict
"""
import collections
import re
import sys

from procmon_parser import ProcmonLogsReader, Rule, dump_configuration

PROGRAMS = ("NewsRO.exe", "msedgewebview2.exe")


def filter_file(target):
    rules = [Rule("PROCESS_NAME", "IS", name, "INCLUDE") for name in PROGRAMS]
    with open(target, "wb") as f:
        dump_configuration({"DestructiveFilter": 1, "FilterRules": rules}, f)


def shorten(path):
    path = re.sub(r"\{?[0-9A-Fa-f]{8}-[0-9A-Fa-f-]{27}\}?", "{guid}", path)
    return re.sub(r"S-1-5-21-[\d-]+", "{sid}", path)


def changes(log, folder):
    folder = folder.rstrip("\\").lower()
    found = collections.Counter()
    inside = events = 0
    with open(log, "rb") as f:
        for event in ProcmonLogsReader(f, should_get_stacktrace=False):
            events += 1
            if event.process.process_name.lower() not in (p.lower() for p in PROGRAMS) or event.result != 0:
                continue
            if not (event.category or "").startswith("Write"):
                continue
            path = event.path
            if path.lower().startswith(folder):
                inside += 1
            elif not re.match(r"^(\\\\\.\\pipe|\\device\\namedpipe|.:\\device\\namedpipe|\\\\\.\\)", path, re.I):
                found[(event.process.process_name, event.operation.name, shorten(path))] += 1
    return events, inside, found


def report(log, folder):
    events, inside, found = changes(log, folder)
    print(f"{events} events, {inside} changes inside {folder}, {sum(found.values())} outside:")
    for (program, operation, path), count in sorted(found.items(), key=lambda x: (x[0][0], x[0][2])):
        print(f"  {program:20} {operation:32} x{count:<5} {path}")


if __name__ == "__main__":
    if sys.argv[1] == "filter":
        filter_file(sys.argv[2])
    else:
        report(sys.argv[2], sys.argv[3])
