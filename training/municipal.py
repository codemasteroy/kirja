"""Downloads the open purchase invoices of Finnish municipalities, and reads who was paid and on
which account it was booked. Reads the open statistics of Finnish names too, for leaving out companies
named after a person. `sources.json` lists the files, their licences and checksums.

    python3 -I municipal.py          # download what is missing and check it
"""

import csv
import hashlib
import json
import re
import subprocess
import sys
from collections import Counter, defaultdict
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
FILES = HERE / "data" / "municipal"
CACHE = HERE / "data" / "pairs.json"
MAX_BYTES = 120_000_000
WORKERS = 4

# The best first: some files have the number of the supplier in "Toimittaja".
SUPPLIER = ["toimittajannimi", "toimittajanimi", "toimittaja"]
ACCOUNT = ["tilinnimi", "tilinimi", "tilinselite", "kirjanpidontilinnimi", "jhstilinnimi", "pääkirjatilinnimi"]


def sources(kind):
    return json.loads((HERE / "sources.json").read_text("utf-8"))[kind]


def path_of(source):
    return FILES / source["file"]


def digest(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def fetch(source):
    """Returns what is wrong, or None."""
    path = path_of(source)
    if not path.exists():
        part = path.with_name(path.name + ".part")
        command = ["curl", "-sSfL", "--proto", "=https", "--proto-redir", "=https", "-m", "420"]
        command += ["--max-filesize", str(MAX_BYTES), "-o", str(part), "--", source["url"]]
        done = subprocess.run(command, capture_output=True, text=True)
        if done.returncode:
            part.unlink(missing_ok=True)
            return f"{source['publisher']}: {done.stderr.strip()}"
        part.replace(path)
    if digest(path) != source["sha256"]:
        return f"{source['publisher']}: {path} is not the file in sources.json"
    return None


def fetch_all():
    FILES.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(WORKERS) as pool:
        problems = [p for p in pool.map(fetch, sources("purchases") + sources("names")) if p]
    if problems:
        sys.exit("\n".join(problems))


def rows(path):
    """The rows of each sheet, as (sheet, cells)."""
    if path.suffix == ".xlsx":
        import openpyxl

        book = openpyxl.load_workbook(path, read_only=True)
        for sheet in book.worksheets:
            # Some files tell a wrong size.
            sheet.reset_dimensions()
            for row in sheet.iter_rows(values_only=True):
                yield sheet.title, ["" if c is None else str(c).strip() for c in row]
        return
    data = path.read_bytes()
    try:
        text = data.decode("utf-8-sig")
    except UnicodeDecodeError:
        text = data.decode("cp1252", "replace")
    delimiter = max(";,\t", key=text[:3000].count)
    for row in csv.reader(text.splitlines(), delimiter=delimiter):
        yield "", [c.strip() for c in row]


def heading(cell):
    return re.sub(r"[^a-zåäö]", "", cell.lower())


def read(path):
    """Counts the rows of each (supplier, account name)."""
    pairs, total = Counter(), 0
    sheet = columns = None
    for title, row in rows(path):
        if title != sheet:
            sheet, columns = title, None
        if columns is None:
            headings = [heading(c) for c in row]
            found = [next((headings.index(n) for n in names if n in headings), None) for names in (SUPPLIER, ACCOUNT)]
            if None not in found:
                columns = found
            elif found[0] is not None and "lasktili" in headings and "tili" in headings:
                # Lappeenranta has the number in "Lask.tili" and the name in "Tili".
                columns = [found[0], headings.index("tili")]
            continue
        # Some files end with a million rows that have only "0,00".
        if len(row) > max(columns) and sum(map(bool, row)) > 1:
            supplier, account = (" ".join(row[i].split()) for i in columns)
            # Hämeenlinna writes "43490 ICT-palvelut".
            account = re.sub(r"^\d{3,}\s+", "", account)
            total += 1
            if supplier and account:
                pairs[supplier, account] += 1
    # The names of private persons are often left empty, but not most of the rows.
    if sum(pairs.values()) * 2 < total:
        raise ValueError(f"{path.name}: most rows have no supplier or account")
    return pairs


def read_source(source):
    return source, read(path_of(source))


def names(source, least=20):
    """The names at least `least` people have, in lower case."""
    found = set()
    for _, row in rows(path_of(source)):
        if len(row) > 1 and row[1].replace(".", "").isdigit() and float(row[1]) >= least:
            found.add(row[0].lower())
    return found


def load():
    """The purchases as {publisher: [[supplier, account name, rows]]}, the first names and the
    surnames. Kept in `data/pairs.json`."""
    fetch_all()
    key = hashlib.sha256((HERE / "sources.json").read_bytes() + Path(__file__).read_bytes()).hexdigest()
    if CACHE.exists():
        cached = json.loads(CACHE.read_text("utf-8"))
        if cached["key"] == key:
            return cached["pairs"], set(cached["first"]), set(cached["last"])
    # The largest first, so that no worker is left alone with one at the end.
    listed = sorted(sources("purchases"), key=lambda s: -path_of(s).stat().st_size)
    with ProcessPoolExecutor(WORKERS) as pool:
        name_lists = pool.map(names, sources("names"))
        # The years of a publisher together, so that it still has one vote for a supplier.
        by_publisher = defaultdict(Counter)
        for source, found in pool.map(read_source, listed):
            if not found:
                sys.exit(f"no purchases were found in {source['file']}")
            by_publisher[source["publisher"]].update(found)
        first, last = name_lists
    pairs = {p: [[s, a, n] for (s, a), n in sorted(found.items())] for p, found in sorted(by_publisher.items())}
    kept = {"key": key, "pairs": pairs, "first": sorted(first), "last": sorted(last)}
    CACHE.write_text(json.dumps(kept, ensure_ascii=False), "utf-8")
    return pairs, first, last


if __name__ == "__main__":
    fetch_all()
