#!/usr/bin/env python3
"""Checks for the hardened study analyzer (red-team RT-B-03/05/06/09/20).

Run: python3 -m unittest tools/test_analyze_study.py   (stdlib only, no sim outputs needed)

Builds a tiny synthetic study folder and checks that
  1. shuffling every CSV's rows leaves the analysis unchanged (pairing is by key, not by row order);
  2. a duplicate or missing unit/block row stops the analysis (DataError);
  3. files from different runs (provenance mismatch) stop the analysis;
  4. the missing-course weight is derived from the frozen course weights when not given;
  5. unregistered sensitivity intervals do not count against the registered family size.
"""
import copy
import importlib.util
import json
import os
import random
import shutil
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("analyze_study", os.path.join(HERE, "analyze_study.py"))
AS = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(AS)

GROUPS = ["runaway", "front", "pace"]
N1, N2, N4, N3, STEPS = 6, 5, 4, 3, 4
HDR = ["# draft5v5 harness output (test). Lines starting with # are metadata.",
       "# label=test", "# engine_commit=abc", "# config_fnv64=0123456789abcdef"]


def pool_maps(n):
    pool = sorted(AS.GLOBAL_POOL) or [10101, 10102, 10103, 10104]
    return pool[:n]


def make_study(d, seed=1, shuffle=False):
    rng = random.Random(seed)
    maps = pool_maps(3)
    weights = {str(c): w for c, w in zip(maps, (0.5, 0.3, 0.19))}   # 0.01 left for the unrunnable rest
    cfg = {"maps": [{"course_set_id": c} for c in maps],
           "study": {"course_weights": weights, "p2_reruns": 4, "format": "2ban", "p3_drafts": N3,
                     "main": {"p1_blocks": N1, "p2_matches": N2, "p4_matches": N4}}}
    sel = {"k": 1, "groups": [{"name": g, "members": []} for g in GROUPS], "counters": ["alt_veto", "alt_veto", "role_swap"]}
    json.dump(cfg, open(os.path.join(d, "config.json"), "w"))
    json.dump(sel, open(os.path.join(d, "selection.json"), "w"))
    r = lambda a, b: rng.randint(a, b)
    p1 = [[c, i, u, r(0, 30), r(0, 30), r(0, 8), r(0, 8), r(0, 5), r(0, 5), r(0, 5), r(0, 5), r(0, 30), r(0, 30)]
          for u in GROUPS for i in range(N1) for c in maps]
    p2 = [[u, b, r(0, 4), r(0, 4), rng.choice("AB"), rng.choice("AB")] for u in GROUPS for b in range(N2)]
    p3 = [[dr, s] + [r(0, 1) for _ in GROUPS] for dr in range(N3) for s in range(STEPS)]
    p4 = [[u, b, pol, r(0, 49), r(0, 49)] for u, ctr in zip(GROUPS, sel["counters"])
          for b in range(N4) for pol in (ctr, "none")]
    tables = {
        "p1_main.csv": (["course_set_id", "block", "unit", "team_f", "team_r", "ind_f", "ind_r", "allyback_f",
                         "allyback_r", "oppback_f", "oppback_r", "opp_f", "opp_r"], p1),
        "p2_main.csv": (["unit", "block", "flips_f", "flips_r", "winner0_f", "winner0_r"], p2),
        "p3_main.csv": (["draft", "step"] + [f"changed_{g}" for g in GROUPS], p3),
        "p4_main.csv": (["unit", "block", "policy", "pts_f", "pts_r"], p4),
    }
    for name, (cols, rows) in tables.items():
        rows = list(rows)
        if shuffle:
            random.Random(seed + 99).shuffle(rows)
        write(os.path.join(d, name), cols, rows)
    return tables


def write(path, cols, rows, header=HDR):
    with open(path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(header) + "\n" + ",".join(cols) + "\n")
        for row in rows:
            fh.write(",".join(str(x) for x in row) + "\n")


def close(x, y, tol=1e-12):
    if isinstance(x, dict):
        return isinstance(y, dict) and x.keys() == y.keys() and all(close(x[k], y[k], tol) for k in x)
    if isinstance(x, (list, tuple)):
        return isinstance(y, (list, tuple)) and len(x) == len(y) and all(close(u, v, tol) for u, v in zip(x, y))
    if isinstance(x, float) or isinstance(y, float):
        return abs(x - y) <= tol * max(1.0, abs(x), abs(y))
    return x == y


def run(d, **kw):
    meta = AS.Meta(d, "MAIN", **kw)
    fam = AS.Family("eb", 0.05, AS.family_size([meta]))
    out = AS.analyse(meta, fam, "now")
    out.pop("provenance", None)
    return meta, fam, out


class AnalyzerChecks(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.tables = make_study(self.d)

    def tearDown(self):
        shutil.rmtree(self.d)

    def test_order_invariance(self):
        _, _, a = run(self.d)
        d2 = tempfile.mkdtemp()
        try:
            make_study(d2, shuffle=True)
            _, _, b = run(d2)
        finally:
            shutil.rmtree(d2)
        # Equal up to float summation order (descriptive sums run in row order).
        self.assertTrue(close(a, b), "analysis changed when rows were shuffled")

    def _rewrite(self, name, fn):
        cols, rows = copy.deepcopy(self.tables[name])
        write(os.path.join(self.d, name), cols, fn(rows))

    def test_duplicate_p2_rejected(self):
        self._rewrite("p2_main.csv", lambda rows: rows + [rows[0]])
        with self.assertRaises(AS.DataError):
            AS.Meta(self.d, "MAIN")

    def test_missing_p4_block_rejected(self):
        self._rewrite("p4_main.csv", lambda rows: rows[1:])
        with self.assertRaises(AS.DataError):
            AS.Meta(self.d, "MAIN")

    def test_missing_p1_cell_rejected(self):
        self._rewrite("p1_main.csv", lambda rows: rows[:-1])
        with self.assertRaises(AS.DataError):
            AS.Meta(self.d, "MAIN")

    def test_missing_p3_step_in_every_draft_rejected(self):
        self._rewrite("p3_main.csv", lambda rows: [r for r in rows if r[1] != 0])
        with self.assertRaises(AS.DataError):
            AS.Meta(self.d, "MAIN")

    def test_incomplete_p1_block_left_out_not_zero(self):
        self._rewrite("p1_main.csv", lambda rows: [r for r in rows if not (r[2] == "runaway" and r[1] == 0)])
        meta = AS.Meta(self.d, "MAIN", strict=False)
        self.assertEqual(len(meta.p1["runaway"]), N1 - 1)
        self.assertEqual(len(meta.p1["front"]), N1 - 1)
        self.assertTrue(any("incomplete blocks" in p for p in meta.problems))
        for u in meta.p1:
            d = meta.p1_desc[u]
            self.assertAlmostEqual(d["direct"] + d["spillover"], sum(meta.p1[u]) / len(meta.p1[u]), places=12)

    def test_duplicates_never_enter_statistics(self):
        _, _, before = run(self.d)
        for name in ("p1_main.csv", "p2_main.csv", "p3_main.csv", "p4_main.csv"):
            self._rewrite(name, lambda rows: rows + rows)
        meta = AS.Meta(self.d, "MAIN", strict=False)
        self.assertTrue(meta.problems)
        fam = AS.Family("eb", 0.05, AS.family_size([meta]))
        after = AS.analyse(meta, fam, "now")
        after.pop("provenance", None)
        for cn in AS.CONSTRUCTS + ("P1m",):
            self.assertTrue(close(before["constructs"][cn], after["constructs"][cn]), cn)

    def test_incomplete_p2_pairs_by_block(self):
        # Drop runaway block 0 and front block 4: only blocks 1-3 may be paired, each with itself.
        self._rewrite("p2_main.csv", lambda rows: [r for r in rows if not ((r[0] == "runaway" and r[1] == 0)
                                                                           or (r[0] == "front" and r[1] == 4))])
        meta = AS.Meta(self.d, "MAIN", strict=False)
        a, b = meta.paired("P2", "runaway", "front")
        self.assertEqual(len(a), N2 - 2)
        self.assertEqual(a, [meta.p2_by["runaway"][i] for i in range(1, N2 - 1)])
        self.assertEqual(b, [meta.p2_by["front"][i] for i in range(1, N2 - 1)])

    def test_incomplete_allowed_when_not_strict(self):
        self._rewrite("p4_main.csv", lambda rows: rows[1:])
        meta = AS.Meta(self.d, "MAIN", strict=False)
        self.assertTrue(any(p.startswith("P4") for p in meta.problems))

    def test_provenance_mismatch_rejected(self):
        cols, rows = self.tables["p2_main.csv"]
        write(os.path.join(self.d, "p2_main.csv"), cols, rows,
              header=[h.replace("engine_commit=abc", "engine_commit=def") for h in HDR])
        with self.assertRaises(AS.DataError):
            AS.Meta(self.d, "MAIN")

    def test_missing_weight_derived(self):
        meta = AS.Meta(self.d, "MAIN")
        self.assertAlmostEqual(meta.w_missing, 0.01, places=12)
        self.assertAlmostEqual(meta.w_missing_derived, 0.01, places=12)
        over = AS.Meta(self.d, "MAIN", missing_weight=0.02)
        self.assertAlmostEqual(over.w_missing, 0.02, places=12)
        self.assertAlmostEqual(over.w_missing_derived, 0.01, places=12)
        self.assertGreater(meta.n_unevaluated, 0)

    def test_unregistered_intervals_not_counted(self):
        meta, fam, _ = run(self.d)
        self.assertLessEqual(fam.used, fam.m)
        before = fam.used
        iv = fam.interval_unregistered([0.1, -0.2, 0.3], 1.0)
        self.assertEqual(fam.used, before)
        self.assertEqual(iv, fam._interval([0.1, -0.2, 0.3], 1.0))


if __name__ == "__main__":
    unittest.main()
