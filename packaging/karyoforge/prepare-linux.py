"""Apply locked GPUI patches in the disposable Linux build snapshot only."""
import hashlib
import os
from pathlib import Path
import subprocess
import shutil
import tarfile
import tomllib

root = Path.cwd()
if root.parent != Path(os.environ.get("KARYOFORGE_WORK", "/work")).resolve() or not root.name.startswith("snapshot.") or (root / ".git").exists():
    raise SystemExit("Expected a disposable /work/snapshot.* source tree")

cache = Path(os.environ["CARGO_HOME"]) / "registry/cache"
lock = Path("Cargo.lock")
blocks = lock.read_text().split("[[package]]")
manifest = Path("Cargo.toml")
toml = manifest.read_text()
assert toml.rsplit("\n[", 1)[1].startswith("patch.crates-io]\n")
for patch in sorted(Path("packaging/karyoforge/patches").glob("*.patch")):
    crate = patch.stem
    name, version = crate.rsplit("-", 1)
    prefix = f'\nname = "{name}"\nversion = "{version}"\n'
    index, = [i for i, block in enumerate(blocks) if block.startswith(prefix)]
    block = blocks[index]
    package = tomllib.loads(block)
    archive, = cache.glob(f"index.crates.io-*/{crate}.crate")
    if hashlib.sha256(archive.read_bytes()).hexdigest() != package["checksum"]:
        raise SystemExit(f"Archive checksum mismatch for {crate}")
    target = Path("vendor") / crate
    if target.exists():
        raise SystemExit(f"Expected clean snapshot, found {target}")
    with tarfile.open(archive) as source:
        source.extractall("vendor", filter="data")
    subprocess.run(["git", "apply", "--no-index", "--whitespace=error",
                    str(patch.resolve())], cwd=target, check=True)
    if name == "gpui-pre-wgpu":
        shutil.copyfile("packaging/karyoforge/damage.rs", target / "src/damage.rs")
        shutil.copyfile("packaging/karyoforge/scroll.rs", target / "src/scroll.rs")
    toml += f'\n{name} = {{ path = "{target}" }}\n'
    # Only the patched package changes provenance. Keep the resolved graph frozen.
    blocks[index] = "".join(line for line in block.splitlines(True)
                            if not line.startswith(("source = ", "checksum = ")))
manifest.write_text(toml)
lock.write_text("[[package]]".join(blocks))
