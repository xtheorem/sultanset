"""Exercise packaging without uploading, building or writing to target/dist."""
from pathlib import Path
import os
import subprocess
import tempfile
import tomllib
import unittest
from unittest.mock import patch

import release


class ReleaseTest(unittest.TestCase):
    def test_publication_metadata_agrees(self):
        def manifest(path):
            return tomllib.loads((release.ROOT / path).read_text(encoding="utf-8"))

        core = manifest("crates/sultanset/Cargo.toml")["package"]
        store = manifest("crates/sultanset-store/Cargo.toml")
        binding = manifest("bindings/python/Cargo.toml")["package"]
        python = manifest("bindings/python/pyproject.toml")["project"]
        self.assertEqual(core["name"], "sultanset")
        self.assertEqual(python["name"], core["name"])
        self.assertEqual(store["package"]["name"], "sultanset-store")
        self.assertEqual(store["dependencies"]["sultanset"]["version"], core["version"])
        self.assertIs(binding["publish"], False)
        for package in (store["package"], binding, python):
            self.assertEqual(package["version"], core["version"])
            self.assertEqual(package["license"], core["license"])
        self.assertEqual(python["urls"]["Repository"], core["repository"])
        self.assertEqual(store["package"]["repository"], core["repository"])
        self.assertEqual(binding["repository"], core["repository"])
        for name in release.LICENSES:
            self.assertEqual((release.ROOT / "bindings/python" / name).read_bytes(),
                             (release.ROOT / name).read_bytes())

    def test_release_tag_must_resolve_to_target_commit(self):
        with patch.object(release, "git", return_value=b"abc\n") as git:
            release.check_tag("1.2.3", "abc")
            git.assert_called_once_with("rev-parse", "--quiet", "--verify", "refs/tags/v1.2.3^{commit}")
            with self.assertRaisesRegex(ValueError, "points to"):
                release.check_tag("1.2.3", "def")
            git.side_effect = subprocess.CalledProcessError(1, "git")
            with self.assertRaisesRegex(ValueError, "missing"):
                release.check_tag("1.2.3", "abc")

    def test_source_ignores_checkout_line_endings(self):
        revision = release.git("rev-parse", "--verify", "--end-of-options",
                               os.environ.get("SULTANSET_REVIEW_TREE", "HEAD")).decode().strip()
        bundles = []
        for mode in ("true", "false", "input"):
            config = {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.autocrlf",
                      "GIT_CONFIG_VALUE_0": mode}
            with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, config):
                root, bundle, _ = release.source_bundle(Path(tmp), revision)
                self.assertNotIn(b"\r", (root / "README.md").read_bytes())
                bundles.append(bundle.read_bytes())
        self.assertEqual(len(set(bundles)), 1)

    def test_links_resolve_inside_the_archive(self):
        files = {"README.md": b"[usage](docs/usage.md#overview)"}
        with self.assertRaisesRegex(ValueError, "broken archive link"):
            release.check_links(files)
        files["docs/usage.md"] = b"[back](../README.md)"
        release.check_links(files)

    def test_repeat_or_refuse(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            a, b = root / "a", root / "b"
            a.write_bytes(b"one")
            b.write_bytes(b"two")
            args = (root / "dist", "1.0", "abcdef", [a, b])
            out = release.distribute(*args)
            self.assertEqual(release.distribute(*args), out)
            original = {f.name: f.read_bytes() for f in out.iterdir()}
            b.write_bytes(b"different")
            with self.assertRaises(FileExistsError):
                release.distribute(*args)
            self.assertEqual(original, {f.name: f.read_bytes() for f in out.iterdir()})
            b.write_bytes(b"two")
            extra = out / "stale.crate"
            extra.write_bytes(b"earlier build")
            with self.assertRaisesRegex(FileExistsError, "unexpected contents"):
                release.distribute(*args)
            self.assertEqual(extra.read_bytes(), b"earlier build")
            extra.unlink()
            (out / "SHA256SUMS").unlink()
            with self.assertRaises(FileExistsError):
                release.distribute(*args)


if __name__ == "__main__":
    unittest.main()
