# IDA script (headless): one JSON line per function of the open database, the evidence `re-match` pairs
# functions on across game versions. Run it on a copy of the .i64, never on one another agent has open:
#   DUMP_OUT=<version>/<module>.jsonl idat -A -Sscripts/re-features.py <copy>.i64
# Fields: ea, name, size, mh (hash of the mnemonic sequence), n (instruction count), calls (callee names,
# "?" for unnamed), ct (callee addresses), strs (string literals referenced), dp (`[instruction index, offset,
# is call]` per register+offset memory operand: the struct-field and vtable-slot offsets `re-match` checks; stack
# slots, `[rsp+…]` and `[rbp+…]` in a frame-pointer function, are left out: their offsets move with the frame).
import hashlib
import json
import os

import ida_auto
import ida_funcs
import ida_ua
import idaapi
import idc
import idautils

ida_auto.auto_wait()
with open(os.environ["DUMP_OUT"], "w") as out:
    for ea in idautils.Functions():
        fn = ida_funcs.get_func(ea)
        stack = {4, 5} if fn.flags & ida_funcs.FUNC_FRAME else {4}  # rsp, and rbp as the frame pointer
        insn = ida_ua.insn_t()
        mn, calls, cts, strs, dps = [], [], [], [], []
        for i, h in enumerate(idautils.FuncItems(ea)):
            m = idc.print_insn_mnem(h)
            mn.append(m)
            ida_ua.decode_insn(insn, h)
            for k in range(2):
                op = insn.ops[k]
                if op.type == idc.o_displ and op.reg not in stack:
                    dps.append([i, op.addr, m in ("call", "jmp")])
            if m == "call":
                t = idc.get_operand_value(h, 0)
                n = idc.get_func_name(t) or idc.get_name(t) or ""
                calls.append(n if n and not n.startswith("sub_") else "?")
                cts.append(t)
            for x in idautils.DataRefsFrom(h):
                ty = idc.get_str_type(x)
                s = idc.get_strlit_contents(x, -1, ty) if ty is not None else None
                if s:
                    strs.append(s.decode("latin-1")[:80])
        out.write(
            json.dumps(
                {
                    "ea": ea,
                    "name": idc.get_func_name(ea),
                    "size": fn.end_ea - fn.start_ea,
                    "mh": hashlib.md5(" ".join(mn).encode()).hexdigest()[:16],
                    "n": len(mn),
                    "calls": calls,
                    "ct": cts,
                    "strs": strs,
                    "dp": dps,
                }
            )
            + "\n"
        )
idaapi.qexit(0)
