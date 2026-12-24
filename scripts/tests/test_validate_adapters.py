import tempfile
import unittest
from pathlib import Path

from scripts.validate_adapters import validate


class ValidateAdapterTests(unittest.TestCase):
    def make_adapter(self, root: Path, manifest: str) -> Path:
        adapter = root / "adapter"
        adapter.mkdir()
        (adapter / "README.md").write_text("A community adapter with practical documented usage, installation instructions, and tests for repeatable validation.\n", encoding="utf-8")
        (adapter / "pongate-adapter.toml").write_text(manifest, encoding="utf-8")
        return adapter

    def test_accepts_valid_metadata_and_permissions(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            adapter = self.make_adapter(
                Path(temporary),
                '''[adapter]\nname="sample"\nversion="1.2.3"\ndescription="Sample"\npongate=">=1.0.0"\nnative="sample"\n[provides]\ntags=["sample"]\n[permissions]\nnet=["*.example.com:443"]\n''',
            )
            self.assertEqual(validate(adapter), [])

    def test_rejects_bad_native_path_and_permission(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            adapter = self.make_adapter(
                Path(temporary),
                '''[adapter]\nname="sample"\nversion="1.2.3"\ndescription="Sample"\npongate=">=1.0.0"\nnative="../sample"\n[provides]\ntags=["sample"]\n[permissions]\nnet=["bad-host"]\n''',
            )
            errors = validate(adapter)
            self.assertTrue(any("native" in error for error in errors))
            self.assertTrue(any("destination" in error for error in errors))


if __name__ == "__main__":
    unittest.main()
