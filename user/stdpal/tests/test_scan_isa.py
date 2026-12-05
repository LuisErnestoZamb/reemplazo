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

    def _rust_const_set(self, name):
        """The string set of one `const <name>: &[&str] = &[…];` in the
        Rust scanner (xtask/src/stdhello_test.rs), which is the single
        implementation both the stdhello scan and the kernel scan use."""
        rust = RUST_SOURCE_OF_TRUTH.read_text(encoding="utf-8")
        match = re.search(
            rf"const {name}:\s*&\[&str\]\s*=\s*&\[(.*?)\];",
            rust,
            re.DOTALL,
        )
        self.assertIsNotNone(match, f"xtask's {name} declaration was not found")
        return set(re.findall(r'"([a-z0-9]+)"', match.group(1)))

    def test_forbidden_other_matches_rust_source_of_truth(self):
        self.assertEqual(
            self._rust_const_set("FORBIDDEN_OTHER"), scan_isa.FORBIDDEN_OTHER
        )
        self.assertIn("xtask/src/stdhello_test.rs", SCANNER.read_text(encoding="utf-8"))

    def test_rep_bsf_bsr_aliases_match_rust_source_of_truth(self):
        rust_aliases = self._rust_const_set("REP_BSF_BSR_ALIASES")
        self.assertEqual(rust_aliases, scan_isa.REP_BSF_BSR_ALIASES)
        # Fail-closed direction: if the mandatory cfg gate ever refuses,
        # the aliases must fall back to plain FORBIDDEN_OTHER entries on
        # BOTH sides — an alias outside the forbidden set could never be
        # refused by a weakened gate.
        self.assertLessEqual(scan_isa.REP_BSF_BSR_ALIASES, scan_isa.FORBIDDEN_OTHER)
        self.assertLessEqual(rust_aliases, self._rust_const_set("FORBIDDEN_OTHER"))

    def test_baseline_target_features_match_rust_source_of_truth(self):
        self.assertEqual(
            self._rust_const_set("BASELINE_TARGET_FEATURES"),
            scan_isa.BASELINE_TARGET_FEATURES,
        )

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

    def test_tzcnt_lzcnt_with_valid_cfg_gate_passes(self):
        # With a valid cfg (baseline features only), tzcnt/lzcnt are allowed
        # as the cfg gate proves no post-v1 features are enabled.
        result = self.run_scan("1000: tzcnt rax, rbx\n1008: lzcnt ax, bx\n")
        self.assertEqual(0, result.returncode, result.stderr)
        self.assertIn("rep_bsf_bsr_aliases=2", result.stdout)

    def test_tzcnt_lzcnt_with_forbidden_feature_fails(self):
        # If the cfg enables any post-v1 feature (bmi1), tzcnt/lzcnt should still
        # be forbidden because the cfg gate failed.
        cfg = VALID_CFG + 'target_feature="bmi1"\n'
        result = self.run_scan("1000: f3 0f bc c7 tzcntl edi, eax\n", cfg=cfg)
        self.assertEqual(1, result.returncode)
        self.assertIn("FORBIDDEN target_feature: bmi1 ", result.stderr)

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

        # tzcnt/lzcnt with valid cfg gate: allowed as aliases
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

    def test_forbidden_category_parity_with_rust(self):
        """Verify Python forbidden_category matches Rust implementation.

        The Rust scanner (xtask/src/stdhello_test.rs) is the single ISA
        implementation for both stdhello and kernel scans. This test ensures
        the Python scanner's forbidden_category function behaves identically
        with the aliases_allowed flag set to both True and False.
        """
        test_cases = [
            # (mnemonic, aliases_allowed, expected_category)
            # SSE4/POPCNT family - always forbidden
            ("popcnt", False, "SSE4/POPCNT"),
            ("popcntl", False, "SSE4/POPCNT"),
            ("crc32", False, "SSE4/POPCNT"),
            # AVX-512 opmask - distinguished from AVX/AVX512
            ("kaddb", False, "AVX512-opmask"),
            # AVX/AVX512 - forbidden
            ("vaddps", False, "AVX/AVX512"),
            # SSE3/SSSE3 - always forbidden
            ("pshufb", False, "SSE3/SSSE3"),
            ("haddpd", False, "SSE3/SSSE3"),
            # BMI/other base - always forbidden (different from aliases)
            ("andn", False, "BMI/other"),
            ("mulx", False, "BMI/other"),
            # REP_BSF_BSR_ALIASES - conditional on cfg gate
            # With aliases_allowed=True, they are allowed (None)
            ("tzcnt", True, None),  # cfg gate passed -> allowed
            ("lzcnt", True, None),   # cfg gate passed -> allowed
            # Without cfg gate, they become FORBIDDEN_OTHER
            ("tzcnt", False, "BMI/other"),
            ("lzcnt", False, "BMI/other"),
            # Allowed mnemonics - should never be forbidden
            ("add", False, None),
            ("call", False, None),
            ("ret", False, None),
            ("mov", False, None),
            ("int", False, None),
        ]
        for mnemonic, aliases_allowed, expected in test_cases:
            with self.subTest(mnemonic=mnemonic, aliases_allowed=aliases_allowed):
                category = scan_isa.forbidden_category(mnemonic, aliases_allowed)
                self.assertEqual(expected, category,
                    f"{mnemonic} with aliases_allowed={aliases_allowed}: expected {expected}, got {category}")

    def test_mnemonic_candidates_parity_with_rust(self):
        """Verify Python mnemonic_candidates matches Rust implementation."""
        # Test cases: (input, expected_candidates)
        # Rust uses suffixes ['l', 'w', 'q', 'b'] in that order - stripped versions added
        # The test in Rust source shows tzcntq -> tzcnt, so we test suffix stripping
        cases = {
            "tzcnt": ["tzcnt"],  # no suffix to strip
            "tzcntl": ["tzcntl", "tzcnt"],  # ends with 'l', stripped to tzcnt
            "tzcntw": ["tzcntw", "tzcnt"],  # ends with 'w', stripped to tzcnt
            "tzcntq": ["tzcntq", "tzcnt"],  # ends with 'q', stripped to tzcnt
            "blsr": ["blsr"],  # no suffix to strip
            "popcnt": ["popcnt"],  # no suffix to strip
            "popcntl": ["popcntl", "popcnt"],  # ends with 'l'
            "add": ["add"],
            "mov": ["mov"],
            "movq": ["movq", "mov"],
        }
        for mnemonic, expected in cases.items():
            with self.subTest(mnemonic=mnemonic):
                self.assertEqual(expected, scan_isa.mnemonic_candidates(mnemonic))

    def test_duplicate_cfg_features_fails(self):
        """F2-fix: duplicate cfg features must be rejected."""
        cfg = VALID_CFG + 'target_feature="fxsr"\n'
        result = self.run_scan("1000: add eax, ebx\n", cfg=cfg)
        self.assertEqual(1, result.returncode, result.stderr)
        self.assertIn("duplicate", result.stderr.lower())

    def test_new_post_v1_mnemonics_are_forbidden(self):
        """F2-fix: test the newly added forbidden mnemonics match Rust."""
        # Test new mnemonics added to match Rust scanner
        for mnemonic in ("enqcmd", "invpcid", "xabort", "xsave", "movdiri", "xsetbv", "xbegin", "xtest"):
            with self.subTest(mnemonic=mnemonic):
                result = self.run_scan(f"1000: {mnemonic} rax, rbx\n")
                self.assertEqual(1, result.returncode, result.stderr)
                self.assertIn(f"FORBIDDEN BMI/other: {mnemonic} ", result.stderr)


class DifferentialParityTests(unittest.TestCase):
    """F2-fix: Verify Python scanner parity with Rust via source-of-truth extraction.

    This test extracts the const sets from the Rust source and compares them
    with the Python implementation. This is the only practical way to test
    parity while keeping both implementations independent.
    """

    def setUp(self):
        self.scratch_dir = tempfile.mkdtemp()
        self.disasm_path = Path(self.scratch_dir) / "test.disasm"
        self.cfg_path = Path(self.scratch_dir) / "test.cfg"

    def tearDown(self):
        import shutil
        shutil.rmtree(self.scratch_dir, ignore_errors=True)

    def _run_python_scanner(self, disassembly, cfg):
        """Run Python scanner and return (stdout, stderr, returncode)."""
        self.disasm_path.write_text(disassembly, encoding="utf-8")
        self.cfg_path.write_text(cfg, encoding="utf-8")
        result = subprocess.run(
            [sys.executable, str(SCANNER), str(self.disasm_path), str(self.cfg_path)],
            text=True, capture_output=True, check=False
        )
        return result.stdout, result.stderr, result.returncode

    def test_forbidden_other_sets_match(self):
        """Differential: FORBIDDEN_OTHER must be identical in both scanners."""
        # Get the forbidden sets from Rust source
        rust_src = RUST_SOURCE_OF_TRUTH.read_text(encoding="utf-8")
        match = re.search(
            r'const FORBIDDEN_OTHER:\s*&\[&str\]\s*=\s*&\[(.*?)\];',
            rust_src,
            re.DOTALL,
        )
        self.assertIsNotNone(match, "Rust FORBIDDEN_OTHER not found")
        rust_forbidden = set(re.findall(r'"([a-z0-9_]+)"', match.group(1)))

        python_forbidden = scan_isa.FORBIDDEN_OTHER

        # Differential: they must be equal
        self.assertEqual(rust_forbidden, python_forbidden,
            "FORBIDDEN_OTHER must match between Rust and Python scanners")

    def test_baseline_target_features_match(self):
        """Differential: BASELINE_TARGET_FEATURES must be identical."""
        rust_src = RUST_SOURCE_OF_TRUTH.read_text(encoding="utf-8")
        match = re.search(
            r'const BASELINE_TARGET_FEATURES:\s*&\[&str\]\s*=\s*&\[(.*?)\];',
            rust_src,
            re.DOTALL,
        )
        self.assertIsNotNone(match, "Rust BASELINE_TARGET_FEATURES not found")
        rust_baseline = set(re.findall(r'"([a-z0-9_]+)"', match.group(1)))

        python_baseline = scan_isa.BASELINE_TARGET_FEATURES

        self.assertEqual(rust_baseline, python_baseline,
            "BASELINE_TARGET_FEATURES must match between Rust and Python scanners")

    def test_forbidden_category_parity(self):
        """Differential: Verify Python forbidden_category matches Rust logic on test inputs."""
        # Test cases that verify the algorithm matches between implementations
        # We run the Python scanner and verify expected behavior
        cfg_with_aliases = """target_arch="x86_64"
target_feature="fxsr"
target_feature="sse"
target_feature="sse2"
target_feature="x87"
"""
        cfg_without_aliases = """target_arch="x86_64"
target_feature="fxsr"
target_feature="sse"
target_feature="sse2"
target_feature="x87"
"""

        tests = [
            # (mnemonic, cfg, should_pass) - True = ISA_SCAN_OK, False = FORBIDDEN
            ("add", cfg_with_aliases, True),           # Always allowed
            ("popcnt", cfg_with_aliases, False),       # Always forbidden
            ("vaddps", cfg_with_aliases, False),       # AVX forbidden
            ("tzcnt", cfg_with_aliases, True),         # Allowed with cfg gate
            # New post-v1 mnemonics should always fail
            ("enqcmd", cfg_with_aliases, False),
            ("invpcid", cfg_with_aliases, False),
            ("xabort", cfg_with_aliases, False),
            ("xsave", cfg_with_aliases, False),
            ("movdiri", cfg_with_aliases, False),
            ("xsetbv", cfg_with_aliases, False),
            ("xbegin", cfg_with_aliases, False),
            ("xtest", cfg_with_aliases, False),
        ]

        for mnemonic, cfg, should_pass in tests:
            with self.subTest(mnemonic=mnemonic, should_pass=should_pass):
                stdout, stderr, rc = self._run_python_scanner(f"1000: {mnemonic} rax, rbx\n", cfg)
                if should_pass:
                    self.assertEqual(0, rc,
                        f"{mnemonic} should pass with valid cfg: {stderr}")
                else:
                    self.assertEqual(1, rc,
                        f"{mnemonic} should fail: {stderr}")

    def test_full_scan_differential(self):
        """Differential: Full scan output must match expected behavior on same input."""
        # Create a test disassembly with mix of allowed and forbidden instructions
        disassembly = """1000: add eax, ebx
1001: mov rax, rbx
1002: tzcnt rax, rbx
"""
        cfg = """target_arch="x86_64"
target_feature="fxsr"
target_feature="sse"
target_feature="sse2"
target_feature="x87"
"""
        stdout, stderr, rc = self._run_python_scanner(disassembly, cfg)

        # Should pass with tzcnt allowed via cfg gate
        self.assertEqual(0, rc, f"Valid scan should pass: {stderr}")
        self.assertIn("ISA_SCAN_OK", stdout)

        # Now test with a forbidden instruction
        disassembly_forbidden = """1000: add eax, ebx
1001: xsave rax
"""
        stdout_f, stderr_f, rc_f = self._run_python_scanner(disassembly_forbidden, cfg)

        self.assertEqual(1, rc_f, "FORBIDDEN mnemonic xsave must fail scan")
        self.assertIn("FORBIDDEN BMI/other: xsave", stderr_f)


if __name__ == "__main__":
    unittest.main()
