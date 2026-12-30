"""Bounded local table operations for the variant viewer. Never evaluate input as code."""
import csv
import gzip
import json
import math
import os
import re
import sqlite3
import sys
import tempfile
from pathlib import Path

PAGE = 100
MAX_LINE = 1024 * 1024
MAX_BYTES = 256 * 1024 * 1024


def field(record, key):
    if key in record:
        return record[key]
    if not key.startswith("INFO."):
        return None
    for part in record["INFO"].split(";"):
        name, sep, value = part.partition("=")
        if name == key[5:]:
            return value if sep else "true"
    return None


def number(value):
    try:
        v = float(value)
        return v if math.isfinite(v) else None
    except (ValueError, TypeError):
        return None


def predicate(text, columns):
    tests = []
    for part in text.split("&&") if text.strip() else []:
        match = re.fullmatch(r"\s*([\w.:-]+)\s*(>=|<=|!=|=|<|>|~)\s*(.+?)\s*", part)
        if not match or match[1] not in columns:
            raise ValueError("Check the filter field and comparison. Join conditions with &&.")
        key, op, expected = match.groups()
        if op in ("<", ">", "<=", ">=") and number(expected) is None:
            raise ValueError("Ordering comparisons need a finite number")
        tests.append((key, op, expected))
        if len(tests) > 16:
            raise ValueError("At most 16 conditions")

    def accepts(record):
        for key, op, expected in tests:
            value = field(record, key)
            if value is None:
                return False
            if op == "=" and value != expected or op == "!=" and value == expected:
                return False
            if op == "~" and expected.casefold() not in value.casefold():
                return False
            if op in ("<", ">", "<=", ">="):
                a, b = number(value), number(expected)
                if a is None or not {"<": a < b, ">": a > b, "<=": a <= b, ">=": a >= b}[op]:
                    return False
        return True
    return accepts


def write_output(path, header, names, records):
    if path.suffix.lower() not in {".vcf", ".tsv"}:
        raise ValueError("Choose a new .vcf or .tsv file")
    # Exclusive publication after the entire result has been written.
    tmp = tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", newline="", dir=path.parent, delete=False)
    try:
        with tmp:
            tsv = path.suffix.lower() == ".tsv"
            if tsv:
                writer = csv.writer(tmp, delimiter="\t", lineterminator="\n")
                writer.writerow(names)
            else:
                tmp.writelines(header)
            for raw, values in records:
                if tsv:
                    writer.writerow(values)
                else:
                    tmp.write(raw + "\n")
                if tmp.tell() > MAX_BYTES:
                    raise ValueError("Export exceeds 256 MiB")
        os.link(tmp.name, path)
    finally:
        os.unlink(tmp.name)


def scan(path, condition, selected, sort, offset, output, folder):
    header = []
    names = []
    annotations = []
    size = 0
    count = 0
    if not path.is_file() or not path.is_absolute():
        raise ValueError("Select an existing VCF file")
    compressed = path.suffix.lower() in {".gz", ".bgz", ".bgzf"}
    if (path.with_suffix("") if compressed else path).suffix.lower() != ".vcf":
        raise ValueError("Select a VCF file, optionally gzip compressed")
    before = path.stat()
    db = sqlite3.connect(Path(folder) / "rows.db")
    try:
        db.execute("PRAGMA journal_mode=OFF")
        db.execute("PRAGMA cache_size=-4096")
        db.execute("PRAGMA max_page_count=65536")
        db.execute("CREATE TABLE matches (n INTEGER PRIMARY KEY, sortkey, raw TEXT)")
        with (gzip.open if compressed else open)(path, "rb") as src:
            while line := src.readline(MAX_LINE + 1):
                if len(line) > MAX_LINE:
                    raise ValueError("Record exceeds 1 MiB")
                text = line.decode("utf-8").rstrip("\r\n")
                if text.startswith("#"):
                    if names:
                        raise ValueError("Unexpected header after column names")
                    size += len(line)
                    if size > 8388608:
                        raise ValueError("Header exceeds 8 MiB")
                    header.append(text + "\n")
                    if text.startswith("##INFO=<ID="):
                        annotations.append("INFO." + text[11:].split(",", 1)[0].split(">", 1)[0])
                    elif text.startswith("#CHROM\t"):
                        names = text[1:].split("\t")
                        if names[:8] != "CHROM POS ID REF ALT QUAL FILTER INFO".split():
                            raise ValueError("Invalid VCF columns")
                        columns = names + annotations
                        show = [k.strip() for k in selected.split(",") if k.strip()] or names[:8]
                        if not 1 <= len(show) <= 32 or not set(show).issubset(columns):
                            raise ValueError("Choose 1 to 32 known column names")
                        key = sort.removeprefix("-")
                        if sort and key not in columns:
                            raise ValueError("Unknown sort column")
                        accepts = predicate(condition, columns)
                    continue
                if not text:
                    continue
                if not names:
                    raise ValueError("Missing VCF column header")
                cells = text.split("\t")
                if len(cells) != len(names):
                    raise ValueError("Wrong number of VCF fields")
                record = dict(zip(names, cells))
                if accepts(record):
                    value = field(record, key) if sort else None
                    count += 1
                    size += len(line)
                    if size > MAX_BYTES or count > 1000000:
                        raise ValueError("Result too large. Narrow the filter.")
                    db.execute("INSERT INTO matches VALUES(?,?,?)",
                               (count, value if number(value) is None else number(value), text))
        if not names:
            raise ValueError("Missing VCF column header")
        after = path.stat()
        if (before.st_size, before.st_mtime_ns, before.st_ino) != (after.st_size, after.st_mtime_ns, after.st_ino):
            raise ValueError("File changed during reading")
        order = "n" if not sort else ("sortkey DESC, n" if sort.startswith("-") else "sortkey, n")
        if sort:
            db.execute("CREATE INDEX ordering ON matches (" + order + ")")

        def records(all_rows=False):
            query = "SELECT raw FROM matches ORDER BY " + order
            rows = db.execute(query) if all_rows else db.execute(query + " LIMIT ? OFFSET ?", (PAGE, offset))
            for (raw,) in rows:
                record = dict(zip(names, raw.split("\t")))
                yield raw, [field(record, k) or "." for k in show]

        if output:
            write_output(Path(output), header, show, records(True))
        return {"rows": [[str(offset + i), "  ·  ".join(v[:64] for v in values)[:1800], raw[:4096]]
                         for i, (raw, values) in enumerate(records(), 1)],
                "status": f"{count} matches · " + " / ".join(show)[:1024],
                "total": count, "columns": ", ".join(columns)[:2048]}
    finally:
        db.close()


if __name__ == "__main__":
    try:
        path, condition, selected, sort, offset, output, folder = sys.argv[1:]
        print(json.dumps(scan(Path(path), condition, selected, sort, int(offset), output, folder), ensure_ascii=False))
    except Exception as error:
        sys.exit(str(error)[:512])
