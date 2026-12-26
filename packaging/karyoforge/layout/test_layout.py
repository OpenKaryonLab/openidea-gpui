from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from layout import fingerprint, main, resolve, train


class LayoutTest(unittest.TestCase):
    def test_trace_order_and_boundaries(self):
        symbols = [(0, 8, b"a"), (8, 2, b"b"), (4095, 2, b"c")]
        profile = train(symbols, [[8, 7, 8], [4096, 8]])
        names, pages = resolve(symbols, profile)
        self.assertEqual(names, [b"b", b"c", b"a"])
        self.assertEqual(pages, 2)

    def test_folded_aliases_share_one_entry(self):
        symbols = [(4, 8, b"alias"), (4, 8, b"body")]
        self.assertEqual(train(symbols, [[8]]), [fingerprint(b"body")])

    def test_reject_unmatched_addresses(self):
        with self.assertRaises(ValueError):
            train([(0, 8, b"a")], [[8]])

    def test_unknown_symbols_are_never_passed_to_the_linker(self):
        names = [str(i).encode() for i in range(10)]
        profile = [fingerprint(name) for name in names]
        available = [(i, 1, name) for i, name in enumerate(names[:-1])]
        self.assertEqual(resolve(available, profile)[0], names[:-1])
        with self.assertRaises(ValueError):
            resolve(available[:-1], profile)

    def test_verify_requires_fewer_pages_for_the_same_functions(self):
        with tempfile.TemporaryDirectory() as work:
            profile = Path(work) / "profile"
            order = Path(work) / "client.order"
            profile.write_text(f"{fingerprint(b'a')} {fingerprint(b'b')}", encoding="ascii")

            def link(action, offset):
                with (
                    patch("sys.argv", ["layout.py", action, "client", str(profile), str(order)]),
                    patch("layout.symbols", return_value=[(0, 8, b"a"), (offset, 8, b"b")]),
                ):
                    main()

            link("order", 4096)
            self.assertEqual(order.read_bytes(), b"a\nb\n")
            for offset in (4096, 8188):
                with self.subTest(offset=offset), self.assertRaisesRegex(SystemExit, "page count"):
                    link("verify", offset)
            link("verify", 8)
            baseline = Path(work) / "client.order.pages"
            baseline.unlink()
            with self.assertRaisesRegex(SystemExit, "baseline page count"):
                link("verify", 8)
            baseline.write_text("invalid", encoding="ascii")
            with self.assertRaisesRegex(SystemExit, "baseline page count"):
                link("verify", 8)
            order.write_bytes(b"b\na\n")
            with self.assertRaisesRegex(SystemExit, "functions changed"):
                link("verify", 8)

    def test_empty_malformed_or_repeated_ids(self):
        key = fingerprint(b"x")
        for bad in ([], ["-o"], [key, key]):
            with self.assertRaises(ValueError):
                resolve([(0, 1, b"x")], bad)


if __name__ == "__main__":
    unittest.main()
