"""Synthetic fixtures for the optional local file viewers. Run with Python 3."""
import gzip
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

WORKERS = Path(__file__).resolve().parents[1] / "src" / "study"


class StudyViews(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def invoke(self, name, *args, error=False):
        result = subprocess.run(
            [sys.executable, "-I", "-B", str(WORKERS / (name + ".py")), *map(str, args)],
            capture_output=True, timeout=10, check=False,
        )
        if error:
            self.assertNotEqual(result.returncode, 0)
            return result.stderr.decode()
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def test_existing_index_only(self):
        path = self.root / "example.fa"
        path.write_bytes(b">demo\nNNNN\nNNNN\n")
        idx = self.root / "example.fa.fai"
        self.assertIn("Missing local index", self.invoke("genome", path, "demo:2-5", error=True))
        self.assertFalse(idx.exists())
        idx.write_bytes(b"demo\t8\t6\t4\t5\n")
        self.assertEqual(self.invoke("genome", path, "demo:2-5")["rows"], [["2", "5", "NNNN"]])
        self.assertIn("coordinate", self.invoke("genome", path, "demo:1-1000001", error=True))

    def test_page_sort_filter_and_full_export(self):
        path = self.root / "example.vcf.gz"
        with gzip.open(path, "wt", encoding="utf-8") as f:
            f.write('##fileformat=VCFv4.2\n##INFO=<ID=ROW,Number=1,Type=Integer,Description="Number">\n')
            f.write("#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n")
            for n in range(1, 151):
                f.write(f"demo\t{n}\t.\tN\t.\t.\tPASS\tROW={n}\n")

        def view(output, condition="FILTER=PASS && INFO.ROW>5", error=False):
            with tempfile.TemporaryDirectory() as work:
                return self.invoke("variants", path, condition, "POS,INFO.ROW", "-POS", 100, output, work, error=error)

        target = self.root / "filtered.tsv"
        result = view(target)
        self.assertEqual(result["total"], 145)
        self.assertEqual(len(result["rows"]), 45)
        self.assertTrue(result["rows"][0][1].startswith("50 "))
        lines = target.read_text().splitlines()
        self.assertEqual(len(lines), 146)
        self.assertEqual(lines[-1], "6\t6")
        view(target, error=True)
        self.assertEqual(lines, target.read_text().splitlines())
        self.assertIn("filter", view("", "BAD=1", error=True))
        vcf = self.root / "filtered.vcf"
        view(vcf)
        self.assertEqual(len(vcf.read_text().splitlines()), 148)


if __name__ == "__main__":
    unittest.main()
