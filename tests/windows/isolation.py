"""What NewsRO.exe and its WebView2 processes changed on the machine, from a Process Monitor log.

    isolation.py filter <config.pmc>
        a Process Monitor filter for only those programs
    isolation.py report <log.pml> <folder> [<folder where files were saved on purpose>]
        every change outside the folders; fails if NewsRO.exe made one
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


# What Windows itself notes about every program that runs, in the name of that program.
KERNEL = re.compile(r"^HKLM\\System\\CurrentControlSet\\Services\\bam\\|^HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Notifications\\Data\\", re.I)
# Not a change: a handle's settings, NTFS keeping its own books, a device or a pipe.
NOTHING = re.compile(r"^(\\\\\.\\|\\device\\namedpipe|.:\\device\\namedpipe|.:\\\$(LogFile|Mft|Extend|BitMap|Directory)\b)", re.I)


def shorten(path):
    path = re.sub(r"\{?[0-9A-Fa-f]{8}-[0-9A-Fa-f-]{27}\}?", "{guid}", path)
    return re.sub(r"S-1-5-21-[\d-]+", "{sid}", path)


def who(process):
    kind = re.search(r"--type=(\S+)", process.command_line or "")
    part = re.search(r"--utility-sub-type=(\S+)", process.command_line or "")
    return " ".join([process.process_name] + ([part.group(1).split(".")[0] if part else kind.group(1)] if kind else []))


def changes(log, folders):
    folders = tuple(f.rstrip("\\").lower() + "\\" for f in folders)
    found = collections.Counter()
    inside = events = 0
    with open(log, "rb") as f:
        for event in ProcmonLogsReader(f, should_get_stacktrace=False):
            events += 1
            if event.process.process_name.lower() not in (p.lower() for p in PROGRAMS) or event.result != 0:
                continue
            operation = event.operation.name
            if not (event.category or "").startswith("Write") or operation == "RegSetInfoKey" or NOTHING.match(event.path):
                continue
            if (event.path.lower() + "\\").startswith(folders):
                inside += 1
            else:
                found[(who(event.process), operation, shorten(event.path))] += 1
    return events, inside, found


def report(log, folders):
    events, inside, found = changes(log, folders)
    if not inside:
        sys.exit("Process Monitor saw nothing in the folder: the measurement did not work")
    groups = {"NewsRO.exe": [], "Windows, about NewsRO.exe": [], "Microsoft WebView2": []}
    for (program, operation, path), count in sorted(found.items(), key=lambda x: (x[0][2], x[0][0])):
        group = "Microsoft WebView2" if not program.startswith("NewsRO") else "Windows, about NewsRO.exe" if KERNEL.match(path) else "NewsRO.exe"
        groups[group].append((f"{program:34} {operation:30} x{count:<5} {path}", count))
    print(f"{events} events, {inside} changes inside {folders[0]}. Outside:")
    for group, lines in groups.items():
        print(f"{group}: {sum(c for _, c in lines)} changes in {len(lines)} places")
        for line, _ in lines:
            print("  " + line)
    if groups["NewsRO.exe"]:
        sys.exit("NewsRO.exe wrote outside its folder")


if __name__ == "__main__":
    if sys.argv[1] == "filter":
        filter_file(sys.argv[2])
    else:
        report(sys.argv[2], sys.argv[3:])
