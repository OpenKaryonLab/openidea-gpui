import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import bounded


def module(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(name + ".py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


watch = module("watch-disk")
batch = module("test-batches")


class Guards(unittest.TestCase):
    def test_refuse_unbounded_and_overlapping_mounts(self):
        with self.assertRaises(ValueError):
            bounded.verify({"/": 1})
        with self.assertRaises(ValueError):
            bounded.verify({"/work": 1})
        with self.assertRaises(ValueError):
            bounded.verify({"/work": 8, "/work/home": 8})

    def test_exclusive(self):
        with tempfile.TemporaryDirectory() as tmp:
            fd = bounded.lock(tmp)
            try:
                with self.assertRaises(BlockingIOError):
                    bounded.lock(tmp)
            finally:
                os.close(fd)

    def test_abort_only_own_container(self):
        cid = "b" * 64
        with patch.object(watch, "docker", side_effect=[cid, cid, cid]) as docker:
            with patch.object(watch, "check_space", side_effect=[None, None, RuntimeError()]):
                with self.assertRaises(RuntimeError):
                    watch.watch(["image"], ["/"])
            create = docker.call_args_list[0].args
            self.assertEqual(create[0], "create")
            for flag in ("--init", "--restart=no", "--read-only", "--network=none"):
                self.assertIn(flag, create)
            docker.assert_called_with("stop", "--timeout=5", cid)

    def test_low_disk_refuses_creation(self):
        with patch.object(watch, "docker") as docker:
            with self.assertRaises(RuntimeError):
                watch.watch(["image"], ["/"], reserve=1_000_000)
            docker.assert_not_called()

    def test_clean_only_successful_test_binaries(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            (root / "debug").mkdir()
            binary = root / "debug/example"
            binary.touch()
            event = dict(reason="compiler-artifact", profile=dict(test=True),
                         target=dict(name="example", kind=["test"]),
                         filenames=[str(binary)], executable=str(binary))
            self.assertEqual(batch.test_output(event, {"example"}, root), binary)
            self.assertIsNone(batch.test_output(event, {"unrelated"}, root))
            self.assertIsNone(batch.test_output(dict(event, profile=dict(test=False)), {"example"}, root))
            other = root / "other"
            other.touch()
            with self.assertRaises(ValueError):
                batch.test_output(dict(event, executable=str(other)), {"example"}, root)
            link = root / "debug/link"
            link.symlink_to(other)
            with self.assertRaises(ValueError):
                batch.test_output(dict(event, executable=str(link)), {"example"}, root)


if __name__ == "__main__":
    unittest.main()
