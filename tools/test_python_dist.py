"""Negative controls for local release checks. No registry or build required."""
import io
from pathlib import Path
import tempfile
import unittest
from zipfile import ZipFile

import check_python_dist as check
from build_wheel import neutral_sbom


class DistributionChecks(unittest.TestCase):
    def record(self, body=b"abc", rows="", extra=False):
        # Published SHA-256 test vector for abc, URL-safe base64 without padding.
        entry = "sultanset/_native.pyd,sha256=ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0,3\n"
        with ZipFile(io.BytesIO(), "w") as wheel:
            wheel.writestr("sultanset/_native.pyd", body)
            if extra:
                wheel.writestr("sultanset/extra.py", b"")
            wheel.writestr("d/RECORD", entry + rows + "d/RECORD,,\n")
            check.check_record(wheel, "d/")

    def test_private_paths_and_cargo_identifiers(self):
        with ZipFile(io.BytesIO(), "w") as wheel:
            wheel.writestr("sultanset/_native.pyd", rb"C:\Users\example\.cargo\lib")
            with self.assertRaisesRegex(ValueError, "local build path"):
                check.check_paths(wheel)
        raw = b'path+file:///tmp/build/sultanset-0.2.0/crates/sultanset#0.2.0'
        clean = b'path+file:///source/crates/sultanset#0.2.0'
        self.assertEqual(neutral_sbom(rb'pkg:cargo/x@1?download_url=file://C:\\Users\\x'),
                         b"pkg:cargo/x@1")
        self.assertEqual(neutral_sbom(raw + b'"' + raw), clean + b'"' + clean)

    def test_complete_matrix(self):
        wheels = [Path(f"sultanset-0.2.0-cp3{v}-cp3{v}-{os}.whl")
                  for v in range(11, 15) for os in ("win_amd64", "manylinux_2_34_x86_64",
                                                   "manylinux_2_34_aarch64", "macosx_11_0_arm64")]
        check.check_matrix(wheels)
        with self.assertRaisesRegex(ValueError, "missing release"):
            check.check_matrix(wheels[:-1])
        with self.assertRaisesRegex(ValueError, "duplicate"):
            check.check_matrix(wheels[:-1] + [wheels[0]])

    def test_matching_wheel_record(self):
        self.record()

    def test_native_payload_changed_with_same_length(self):
        with self.assertRaisesRegex(ValueError, "incorrect RECORD"):
            self.record(body=b"abd")

    def test_unlisted_file_or_duplicate_record_row(self):
        with self.assertRaisesRegex(ValueError, "missing RECORD"):
            self.record(extra=True)
        with self.assertRaisesRegex(ValueError, "duplicate RECORD"):
            self.record(rows="sultanset/_native.pyd,,\n")

    def test_upload_folder_must_contain_only_distributions(self):
        with tempfile.TemporaryDirectory() as name:
            directory = Path(name)
            for path in ("candidate.whl", "candidate.tar.gz", "SHA256SUMS"):
                (directory / path).touch()
            with self.assertRaisesRegex(ValueError, "unexpected item"):
                check.verify(directory)


if __name__ == "__main__":
    unittest.main()
