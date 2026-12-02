#!/usr/bin/env python3
"""Reject post-x86-64-v1 instructions in llvm-objdump Intel disassembly."""

import re
import sys
from collections import Counter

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

INSTRUCTION = re.compile(r"^\s*([0-9a-f]+):\s+([a-z][a-z0-9.]*)\b", re.IGNORECASE)
OPMASK = re.compile(
    r"^k(?:add|and|andn|mov|not|or|ortest|shiftl|shiftr|test|unpck|xnor|xor)[bwdq]$"
)
PREFIXES = {"bnd", "data16", "lock", "notrack", "rep", "repe", "repne", "repnz", "repz"}


def main() -> int:
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} <llvm-objdump-disassembly>", file=sys.stderr)
        return 2

    counts = Counter()
    locations = {}
    with open(sys.argv[1], encoding="utf-8") as disassembly:
        for line_number, line in enumerate(disassembly, 1):
            match = INSTRUCTION.match(line)
            if not match:
                continue
            mnemonic = match.group(2).lower()
            if mnemonic in PREFIXES:
                remainder = line[match.end():].lstrip()
                following = re.match(r"([a-z][a-z0-9.]*)\b", remainder, re.IGNORECASE)
                if following:
                    mnemonic = following.group(1).lower()
            counts[mnemonic] += 1
            locations.setdefault(mnemonic, line_number)

    forbidden = {}
    for mnemonic in counts:
        if (mnemonic.startswith("v") and mnemonic not in {"verr", "verw"}) or OPMASK.match(mnemonic):
            forbidden[mnemonic] = "AVX/AVX512"
        elif mnemonic in SSE4_POPCNT:
            forbidden[mnemonic] = "SSE4/POPCNT"
        elif mnemonic in SSE3_SSSE3:
            forbidden[mnemonic] = "SSE3/SSSE3"

    if forbidden:
        for mnemonic, category in sorted(forbidden.items()):
            print(
                f"FORBIDDEN {category}: {mnemonic} "
                f"(count={counts[mnemonic]}, first disassembly line={locations[mnemonic]})",
                file=sys.stderr,
            )
        print(f"ISA_SCAN_FAIL forbidden_mnemonics={len(forbidden)}", file=sys.stderr)
        return 1

    print(
        "ISA_SCAN_OK "
        f"instructions={sum(counts.values())} unique_mnemonics={len(counts)} "
        "sse3_ssse3=0 sse4_popcnt=0 avx_avx512=0"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
