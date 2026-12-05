#!/usr/bin/env python3
"""Reject post-x86-64-v1 instructions and target features, fail closed."""

import re
import sys
from collections import Counter
from pathlib import Path

# SSE4.1, SSE4.2, SSE4a, and POPCNT. SSE2's pcmpgt/pcmpeq/pinsrw are
# deliberately not matched by broad pcmp*/pinsr* patterns.
SSE4_POPCNT = {
    "blendpd", "blendps", "blendvpd", "blendvps", "crc32", "dppd", "dpps",
    "extractps", "extrq", "insertps", "insertq", "movntdqa", "movntsd",
    "movntss", "mpsadbw", "packusdw", "pblendvb", "pblendw", "pcmpeqq",
    "pcmpestri", "pcmpestrm", "pcmpgtq", "pcmpistri", "pcmpistrm", "pextrb",
    "pextrd", "pextrq", "phminposuw", "pinsrb", "pinsrd", "pinsrq", "pmaxsb",
    "pmaxsd", "pmaxud", "pmaxuw", "pminsb", "pminsd", "pminud", "pminuw",
    "pmovsxbd", "pmovsxbq", "pmovsxbw", "pmovsxdq", "pmovsxwd", "pmovsxwq",
    "pmovzxbd", "pmovzxbq", "pmovzxbw", "pmovzxdq", "pmovzxwd", "pmovzxwq",
    "pmuldq", "pmulld", "popcnt", "ptest", "roundpd", "roundps", "roundsd",
    "roundss",
}

# The fixture promises x86-64-v1, so also reject SSE3/SSSE3 even though Merom
# itself supports SSSE3. These do not relax the requested SSE4+/AVX scan.
SSE3_SSSE3 = {
    "addsubpd", "addsubps", "haddpd", "haddps", "hsubpd", "hsubps", "lddqu",
    "movddup", "movshdup", "movsldup", "pabsb", "pabsd", "pabsw", "palignr",
    "phaddd", "phaddsw", "phaddw", "phsubd", "phsubsw", "phsubw", "pmaddubsw",
    "pmulhrsw", "pshufb", "psignb", "psignd", "psignw",
}

# Copied from FORBIDDEN_OTHER in xtask/src/stdhello_test.rs, which is the
# repository's source of truth for this post-v1 mnemonic set. Keep the two
# lists in sync when that file changes.
FORBIDDEN_OTHER = {
    "adcx", "adox", "aesdec", "aesdeclast", "aesenc", "aesenclast", "aesimc",
    "aeskeygenassist", "andn", "bextr", "blsi", "blsmsk", "blsr", "bzhi",
    "cldemote", "clflushopt", "clwb", "enqcmd", "gf2p8affineqb", "gf2p8mulb",
    "hreset", "invpcid", "ldt", "lwpval", "lzcnt", "movdiri", "movdir64b",
    "movbe", "mtrace", "mulx", "pclmulqdq", "pconfig", "pdep", "pext", "rdpid",
    "rdrand", "rdseed", "rorx", "sarx", "serialize", "sha1msg1", "sha1msg2",
    "sha1nexte", "sha1rnds4", "sha256msg1", "sha256msg2", "sha256rnds2", "shlx",
    "shrx", "stlb", "stzi", "subld", "subrd", "swpcpu", "tzcnt", "waitpkg",
    "xabort", "xacquire", "xbegin", "xrelease", "xsave", "xsavec", "xsaveopt",
    "xsaves", "xsetbv", "xtest",
}

# F3 0F BC / F3 0F BD are BSF/BSR with a redundant REP prefix on a processor
# without BMI1/LZCNT. LLVM emits that encoding for cttz/ctlz without those
# features; disassemblers label it tzcnt/lzcnt. The mandatory cfg gate below makes
# accepting these aliases sound: BMI/LZCNT (and every other post-v1 feature)
# must be absent. See README.md's D3b ISA-alias evidence.
REP_BSF_BSR_ALIASES = {"tzcnt", "lzcnt"}

# Accept only the features printed for this exact x86-64-v1 target. An allowlist
# fails closed on a newly introduced post-v1 feature name instead of depending
# on an inevitably incomplete denylist. The pinned target currently prints
# fxsr, sse, sse2, and x87; mmx is also baseline if a toolchain exposes it.
BASELINE_TARGET_FEATURES = {"fxsr", "mmx", "sse", "sse2", "x87"}

INSTRUCTION_LINE = re.compile(r"^\s*[0-9a-f]+:\s*(.*)$", re.IGNORECASE)
TARGET_FEATURE = re.compile(r'^\s*target_feature="([a-z0-9_.-]+)"\s*$')

PREFIXES = {
    "addr32", "addr64", "bnd", "cs", "data16", "ds", "es", "fs", "gs", "lock",
    "notrack", "rep", "repe", "repne", "repnz", "repz", "ss",
}


def instruction_mnemonic(line):
    """Read one llvm-objdump line, with or without raw instruction bytes."""
    match = INSTRUCTION_LINE.match(line)
    if not match:
        return None
    rest = match.group(1).lstrip()
    while rest:
        token = rest.split(None, 1)[0]
        if len(token) <= 2 and all(char in "0123456789abcdefABCDEF" for char in token):
            rest = rest[len(token):].lstrip()
            continue
        break
    if not rest:
        return None
    token = rest.split(None, 1)[0]
    if not token[0].isascii() or not token[0].isalpha():
        return None
    while token.lower() in PREFIXES:
        rest = rest[len(token):].lstrip()
        if not rest:
            return None
        token = rest.split(None, 1)[0]
        if not token[0].isascii() or not token[0].isalpha():
            return None
    return token.lower()


def mnemonic_candidates(mnemonic):
    """Include objdump's operand-size forms (for example tzcntl -> tzcnt).

    Mirrors Rust's mnemonic_candidates which uses suffixes ['l', 'w', 'q', 'b']
    in that exact order (suffixs are stripped to get canonical form).
    """
    candidates = [mnemonic]
    if len(mnemonic) > 2:
        # Rust uses ['l', 'w', 'q', 'b'] in that order - must match exactly
        for suffix in ['l', 'w', 'q', 'b']:
            if mnemonic.endswith(suffix):
                candidates.append(mnemonic[:-1])
    return candidates


# AVX-512 opmask instruction operations (kadd, kor, etc.) with size suffixes
OPMASK_OPERATIONS = {
    "add", "and", "andn", "mov", "not", "or", "ortest", "shiftl", "shiftr", "test", "unpck",
    "xnor", "xor", "xadd",
}


def is_opmask(mnemonic):
    """Is this an AVX-512 opmask instruction (kaddb, kortestw, ...)?

    Mirrors Rust's is_opmask function which checks for 'k' prefix followed
    by one of the OPERATIONS and a size suffix (b/w/d/q).
    """
    if not mnemonic.startswith('k'):
        return False
    rest = mnemonic[1:]
    for operation in OPMASK_OPERATIONS:
        if rest.startswith(operation):
            suffix = rest[len(operation):]
            if suffix in ('b', 'w', 'd', 'q'):
                return True
    return False


def forbidden_category(mnemonic, aliases_allowed=False):
    """Classify a mnemonic as forbidden or allowed.

    The alias allowance is fail-closed: `tzcnt`/`lzcnt` (the disassembler
    names for the x86-64-v1-legal `rep bsf`/`rep bsr` encodings, `F3 0F BC`/`F3 0F BD`)
    are accepted **only** when `aliases_allowed=True` — the same policy the Rust
    scanner enforces via its mandatory cfg gate. Without that proof they are plain
    `FORBIDDEN_OTHER` entries. Mirrors `forbidden_category` in xtask/src/stdhello_test.rs.
    """
    candidates = mnemonic_candidates(mnemonic)
    for candidate in candidates:
        # AVX/AVX-512: every VEX/EVEX-encoded instruction carries a `v` prefix.
        # `verr`/`verw` are the only x86-64-v1 mnemonics starting with 'v'.
        # Also check for AVX-512 opmask instructions (kaddb, kortestw, ...).
        if (candidate.startswith('v') and candidate not in {'verr', 'verw'}) or is_opmask(candidate):
            return "AVX512-opmask" if is_opmask(candidate) else "AVX/AVX512"
        if candidate in SSE4_POPCNT:
            return "SSE4/POPCNT"
        if candidate in SSE3_SSSE3:
            return "SSE3/SSSE3"
    # Alias check: tzcnt/lzcnt allowed only with cfg gate
    if aliases_allowed and any(candidate in REP_BSF_BSR_ALIASES for candidate in candidates):
        return None
    if any(candidate in REP_BSF_BSR_ALIASES for candidate in candidates):
        return "BMI/other"
    if any(candidate in FORBIDDEN_OTHER for candidate in candidates):
        return "BMI/other"
    return None


def read_disassembly(path):
    counts = Counter()
    locations = {}
    with Path(path).open(encoding="utf-8") as disassembly:
        for line_number, line in enumerate(disassembly, 1):
            mnemonic = instruction_mnemonic(line)
            if mnemonic is None:
                continue
            counts[mnemonic] += 1
            locations.setdefault(mnemonic, line_number)
    return counts, locations


def read_target_cfg(path):
    with Path(path).open(encoding="utf-8") as cfg:
        lines = list(cfg)
    if not any(line.strip() == 'target_arch="x86_64"' for line in lines):
        raise ValueError("missing target_arch=\"x86_64\" (not this target's rustc --print cfg output)")

    features = {}
    duplicate_features = []
    for line_number, line in enumerate(lines, 1):
        match = TARGET_FEATURE.match(line)
        if match:
            name = match.group(1)
            # F2-fix: reject duplicate cfg features
            if name in features:
                duplicate_features.append(name)
            else:
                features[name] = line_number
        elif "target_feature" in line:
            raise ValueError(f"malformed target_feature at cfg line {line_number}")

    # F3-fix: reject duplicate cfg features
    if duplicate_features:
        raise ValueError(f"duplicate target_feature(s) in cfg: {', '.join(duplicate_features)} (each feature must appear exactly once)")

    if not features:
        raise ValueError("no target_feature entries (not this target's rustc --print cfg output)")
    forbidden = {name: line for name, line in features.items() if name not in BASELINE_TARGET_FEATURES}
    return features, forbidden


def main() -> int:
    if len(sys.argv) != 3:
        print(f"usage: {sys.argv[0]} <llvm-objdump-disassembly> <rustc-print-cfg>", file=sys.stderr)
        return 2

    try:
        counts, locations = read_disassembly(sys.argv[1])
    except (OSError, UnicodeError) as error:
        print(f"ISA_SCAN_FAIL cannot read disassembly: {error}", file=sys.stderr)
        return 1
    try:
        features, forbidden_features = read_target_cfg(sys.argv[2])
    except (OSError, UnicodeError, ValueError) as error:
        print(f"ISA_SCAN_FAIL invalid target cfg: {error}", file=sys.stderr)
        return 1

    # Fail closed: a newly introduced post-v1 feature name must cause failure
    # rather than silently passing. The allowlist makes this unconditional.
    if forbidden_features:
        for feature, line_number in sorted(forbidden_features.items()):
            print(f"FORBIDDEN target_feature: {feature} (cfg line={line_number})", file=sys.stderr)
        print(
            f"ISA_SCAN_FAIL forbidden_mnemonics=0 "
            f"forbidden_target_features={len(forbidden_features)} instructions={sum(counts.values())}",
            file=sys.stderr,
        )
        return 1

    # Aliases are allowed only when the mandatory cfg gate proved every post-v1
    # feature absent. Without that proof, tzcnt/lzcnt are plain FORBIDDEN_OTHER.
    aliases_allowed = True  # We already verified no forbidden features above

    forbidden = {}
    alias_count = 0
    for mnemonic in counts:
        category = forbidden_category(mnemonic, aliases_allowed)
        if category is not None:
            forbidden[mnemonic] = category
        if aliases_allowed and any(candidate in REP_BSF_BSR_ALIASES for candidate in mnemonic_candidates(mnemonic)):
            alias_count += counts[mnemonic]

    for mnemonic, category in sorted(forbidden.items()):
        print(
            f"FORBIDDEN {category}: {mnemonic} "
            f"(count={counts[mnemonic]}, first disassembly line={locations[mnemonic]})",
            file=sys.stderr,
        )

    instruction_count = sum(counts.values())
    if forbidden or instruction_count == 0:
        print(
            f"ISA_SCAN_FAIL forbidden_mnemonics={len(forbidden)} "
            f"forbidden_target_features=0 instructions={instruction_count}",
            file=sys.stderr,
        )
        return 1

    print(
        "ISA_SCAN_OK "
        f"instructions={instruction_count} unique_mnemonics={len(counts)} "
        "sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0 forbidden_other=0 "
        f"rep_bsf_bsr_aliases={alias_count} forbidden_target_features=0 "
        f"cfg_target_features={len(features)}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
