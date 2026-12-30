"""Local read-only index adapter. Never build indexes or retrieve external data."""
import json
import os
import re
import sys
from pathlib import Path


def region(text):
    match = re.fullmatch(r"([^:\s]+):([\d,]+)-([\d,]+)", text)
    if not match:
        raise ValueError("Expected name:start-end")
    name, start, end = match.groups()
    start, end = int(start.replace(",", "")), int(end.replace(",", ""))
    if not (1 <= start <= end <= 2147483647 and end - start < 1000000):
        raise ValueError("Choose 1 to 1,000,000 positions within the coordinate range")
    return name, start - 1, end


def index(path, *extensions):
    for suffix in extensions:
        for idx in (Path(str(path) + suffix), path.with_suffix(suffix)):
            if idx.is_file():
                return str(idx)
    raise ValueError("Missing local index " + " or ".join(extensions))


def query(path, locus):
    name, left, right = region(locus)
    os.environ["REF_PATH"] = os.devnull
    os.environ["REF_CACHE"] = os.devnull
    try:
        import pysam
    except ImportError as exc:
        raise ValueError("Genome Browser needs pysam in the system Python 3 environment") from exc
    kind = path.suffix.lower()
    compressed = kind in {".gz", ".bgz", ".bgzf"}
    if compressed:
        kind = path.with_suffix("").suffix.lower()
    rows = []
    result = {"rows": rows, "status": f"{name}:{left + 1}-{right}"}
    if kind in {".fa", ".fasta", ".fna", ".faa"}:
        options = {"filepath_index": index(path, ".fai")}
        if compressed:
            options["filepath_index_compressed"] = index(path, ".gzi")
        with pysam.FastaFile(str(path), **options) as src:
            if right > src.get_reference_length(name):
                raise ValueError("Interval extends past the end of the reference")
            for pos in range(left, min(right, left + 4096), 80):
                end = min(right, left + 4096, pos + 80)
                rows.append([str(pos + 1), str(end), src.fetch(name, pos, end)])
            if right - left > 4096:
                result["status"] += " · first 4,096 positions shown"
        return result
    if kind == ".bam":
        reader = pysam.AlignmentFile(str(path), "rb", index_filename=index(path, ".bai", ".csi"),
                                    require_index=True)
    elif kind == ".cram":
        # Explicit local reference only. Do not follow a reference URI in a header.
        ref = Path(str(path) + ".fa")
        if not ref.is_file() or not Path(str(ref) + ".fai").is_file():
            raise ValueError("CRAM requires a local .cram.fa reference and its .fai index")
        reader = pysam.AlignmentFile(str(path), "rc", index_filename=index(path, ".crai"),
                                    require_index=True, reference_filename=str(ref))
    elif kind == ".bcf":
        reader = pysam.VariantFile(str(path), "rb", index_filename=index(path, ".csi"))
    elif compressed and kind in {".vcf", ".bed", ".gtf", ".gff", ".gff3"}:
        reader = pysam.TabixFile(str(path), index=index(path, ".tbi", ".csi"))
    else:
        raise ValueError("Select indexed FASTA, BAM, CRAM, BCF or a tabix-indexed track")
    with reader:
        for entry in reader.fetch(name, left, right):
            if len(rows) == 200:
                result["status"] += " · first 200 overlaps shown"
                break
            if kind in {".bam", ".cram"}:
                start, end = entry.reference_start + 1, entry.reference_end
                detail = entry.to_string()
            elif kind == ".bcf":
                start, end, detail = entry.pos, entry.stop, str(entry)
            else:
                detail = entry
                fields = entry.split("\t", 5)
                if kind == ".bed":
                    start, end = int(fields[1]) + 1, int(fields[2])
                elif kind == ".vcf":
                    start = int(fields[1])
                    end = start + max(0, len(fields[3]) - 1)
                else:
                    start, end = int(fields[3]), int(fields[4])
            rows.append([str(start), str(end or start), detail.rstrip()[:2048]])
    return result


if __name__ == "__main__":
    try:
        path = Path(sys.argv[1])
        if not path.is_absolute() or not path.is_file():
            raise ValueError("Select an existing file")
        print(json.dumps(query(path, sys.argv[2]), ensure_ascii=False))
    except Exception as error:
        sys.exit(str(error)[:512])
