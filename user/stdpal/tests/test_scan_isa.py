import importlib.util
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCANNER = Path(__file__).resolve().parents[1] / "scan_isa.py"
RUST_SOURCE_OF_TRUTH = (
    Path(__file__).resolve().parents[3] / "xtask" / "src" / "stdhello_test.rs"
)
SPEC = importlib.util.spec_from_file_location("scan_isa", SCANNER)
scan_isa = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(scan_isa)

VALID_CFG = """target_arch=\"x86_64\"
target_os=\"reemplazo\"
target_feature=\"fxsr\"
target_feature=\"sse\"
target_feature=\"sse2\"
target_feature=\"x87\"
"""


class ScanIsaTests(unittest.TestCase):
    def run_scan(self, disassembly, cfg=VALID_CFG, cfg_exists=True, extra_args=()):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            disassembly_path = root / "artifact.disasm"
            disassembly_path.write_text(disassembly, encoding="utf-8")
            cfg_path = root / "target-cfg.txt"
            if cfg_exists:
                cfg_path.write_text(cfg, encoding="utf-8")
            return subprocess.run(
                [
                    sys.executable,
                    str(SCANNER),
                    str(disassembly_path),
                    str(cfg_path),
                    *extra_args,
                ],
                text=True,
                capture_output=True,
                check=False,
            )

    def test_forbidden_other_matches_rust_source_of_truth(self):
        rust = RUST_SOURCE_OF_TRUTH.read_text(encoding="utf-8")
        match = re.search(
            r"const FORBIDDEN_OTHER:\s*&\[&str\]\s*=\s*&\[(.*?)\];",
            rust,
            re.DOTALL,
        )
        self.assertIsNotNone(match, "xtask's FORBIDDEN_OTHER declaration was not found")
        rust_set = set(re.findall(r'"([a-z0-9]+)"', match.group(1)))
        self.assertEqual(rust_set, scan_isa.FORBIDDEN_OTHER)
        self.assertIn("xtask/src/stdhello_test.rs", SCANNER.read_text(encoding="utf-8"))

    def test_rep_bsf_alias_passes_with_baseline_cfg(self):
        result = self.run_scan("8000002097: f3 44 0f bc c7 tzcntl edi, r8d\n")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertIn("rep_bsf_bsr_aliases=1", result.stdout)
        self.assertIn("forbidden_other=0", result.stdout)
        self.assertIn("forbidden_target_features=0", result.stdout)

    def test_alias_and_bmi_cfg_together_fail(self):
        cfg = VALID_CFG + 'target_feature="bmi1"\n'
        result = self.run_scan("1000: f3 0f bc c7 tzcntl edi, eax\n", cfg=cfg)
        self.assertEqual(1, result.returncode)
        self.assertIn("FORBIDDEN target_feature: bmi1 ", result.stderr)
        self.assertIn("forbidden_target_features=1", result.stderr)
        self.assertNotIn("ISA_SCAN_OK", result.stdout)

    def test_every_bmi_or_lzcnt_feature_fails_even_with_clean_disassembly(self):
        for feature in ("bmi1", "bmi2", "lzcnt"):
            with self.subTest(feature=feature):
                cfg = VALID_CFG + f'target_feature="{feature}"\n'
                result = self.run_scan("1000: add eax, ebx\n", cfg=cfg)
                self.assertEqual(1, result.returncode)
                self.assertIn(f"FORBIDDEN target_feature: {feature} ", result.stderr)
                self.assertIn("forbidden_target_features=1", result.stderr)

    def test_bmi_and_other_post_v1_mnemonics_fail(self):
        for mnemonic in ("andn", "bzhi", "pdep", "pext", "mulx", "movbe", "rdrand", "adcx"):
            with self.subTest(mnemonic=mnemonic):
                result = self.run_scan(f"1000: {mnemonic} eax, ebx, ecx\n")
                self.assertEqual(1, result.returncode)
                self.assertIn(f"FORBIDDEN BMI/other: {mnemonic} ", result.stderr)
                self.assertIn("forbidden_mnemonics=1", result.stderr)

    def test_sse42_and_avx_fail(self):
        result = self.run_scan("1000: crc32 eax, ebx\n1001: vpxor xmm0, xmm1, xmm2\n")
        self.assertEqual(1, result.returncode)
        self.assertIn("FORBIDDEN SSE4/POPCNT: crc32 ", result.stderr)
        self.assertIn("FORBIDDEN AVX/AVX512: vpxor ", result.stderr)
        self.assertIn("forbidden_mnemonics=2", result.stderr)

    def test_operand_size_suffixes_do_not_hide_forbidden_mnemonics(self):
        for mnemonic, category, reported in (
            ("crc32l", "SSE4/POPCNT", "crc32l"),
            ("vpxord", "AVX/AVX512", "vpxord"),
            ("andnq", "BMI/other", "andnq"),
        ):
            with self.subTest(mnemonic=mnemonic):
                result = self.run_scan(f"1000: {mnemonic} eax, ebx, ecx\n")
                self.assertEqual(1, result.returncode)
                self.assertIn(f"FORBIDDEN {category}: {reported} ", result.stderr)

        result = self.run_scan("1000: tzcntq rax, rbx\n1008: lzcntw ax, bx\n")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertIn("rep_bsf_bsr_aliases=2", result.stdout)

    def test_suffix_candidate_does_not_truncate_blsr(self):
        self.assertEqual(["blsr"], scan_isa.mnemonic_candidates("blsr"))
        self.assertEqual(["tzcntq", "tzcnt"], scan_isa.mnemonic_candidates("tzcntq"))
        result = self.run_scan("1000: blsr eax, ebx\n")
        self.assertEqual(1, result.returncode)
        self.assertIn("FORBIDDEN BMI/other: blsr ", result.stderr)

    def test_instruction_parser_skips_bytes_and_prefixes(self):
        cases = {
            "1000: f3 44 0f bc c7 tzcntl edi, r8d": "tzcntl",
            "1000: data16 cs nopw [rax]": "nopw",
            "1000: lock cmpxchg [rax], rbx": "cmpxchg",
            "1000: rep bsf eax, edi": "bsf",
            "1000: add eax, ebx": "add",
            "1000: 66 90 data16 nop": "nop",
            "1000: lock": None,
        }
        for line, expected in cases.items():
            with self.subTest(line=line):
                self.assertEqual(expected, scan_isa.instruction_mnemonic(line))

    def test_empty_disassembly_fails(self):
        result = self.run_scan("")
        self.assertEqual(1, result.returncode)
        self.assertIn("ISA_SCAN_FAIL", result.stderr)
        self.assertIn("instructions=0", result.stderr)
        self.assertNotIn("ISA_SCAN_OK", result.stdout)

    def test_missing_cfg_fails(self):
        result = self.run_scan("1000: add eax, ebx\n", cfg_exists=False)
        self.assertEqual(1, result.returncode)
        self.assertIn("ISA_SCAN_FAIL invalid target cfg:", result.stderr)

    def test_empty_cfg_fails(self):
        result = self.run_scan("1000: add eax, ebx\n", cfg="")
        self.assertEqual(1, result.returncode)
        self.assertIn("missing target_arch", result.stderr)

    def test_cfg_without_x86_64_arch_fails(self):
        cfg = VALID_CFG.replace('target_arch="x86_64"', 'target_arch="aarch64"')
        result = self.run_scan("1000: add eax, ebx\n", cfg=cfg)
        self.assertEqual(1, result.returncode)
        self.assertIn("missing target_arch", result.stderr)

    def test_cfg_without_features_fails(self):
        cfg = 'target_arch="x86_64"\ntarget_os="reemplazo"\n'
        result = self.run_scan("1000: add eax, ebx\n", cfg=cfg)
        self.assertEqual(1, result.returncode)
        self.assertIn("no target_feature entries", result.stderr)

    def test_malformed_target_feature_fails(self):
        for line in (
            'target_feature = "sse2"',
            'target_feature="sse2" trailing',
            'target_feature="SSE2"',
        ):
            with self.subTest(line=line):
                result = self.run_scan("1000: add eax, ebx\n", cfg=VALID_CFG + line + "\n")
                self.assertEqual(1, result.returncode)
                self.assertIn("malformed target_feature", result.stderr)

    def test_unknown_cfg_feature_fails_closed(self):
        cfg = VALID_CFG + 'target_feature="future-post-v1-feature"\n'
        result = self.run_scan("1000: add eax, ebx\n", cfg=cfg)
        self.assertEqual(1, result.returncode)
        self.assertIn("FORBIDDEN target_feature: future-post-v1-feature ", result.stderr)

    def test_cfg_argument_is_mandatory(self):
        with tempfile.TemporaryDirectory() as directory:
            disassembly = Path(directory) / "artifact.disasm"
            disassembly.write_text("1000: add eax, ebx\n", encoding="utf-8")
            result = subprocess.run(
                [sys.executable, str(SCANNER), str(disassembly)],
                text=True,
                capture_output=True,
                check=False,
            )
        self.assertEqual(2, result.returncode)
        self.assertIn("<rustc-print-cfg>", result.stderr)
        self.assertNotIn("ISA_SCAN_OK", result.stdout)


if __name__ == "__main__":
    unittest.main()
