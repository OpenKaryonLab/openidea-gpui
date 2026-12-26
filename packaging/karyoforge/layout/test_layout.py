import unittest

from layout import fingerprint, resolve, train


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

    def test_empty_malformed_or_repeated_ids(self):
        key = fingerprint(b"x")
        for bad in ([], ["-o"], [key, key]):
            with self.assertRaises(ValueError):
                resolve([(0, 1, b"x")], bad)


if __name__ == "__main__":
    unittest.main()
