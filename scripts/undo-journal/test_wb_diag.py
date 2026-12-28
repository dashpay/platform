"""Fail closed on broken trace twins and unmatched trials."""
import unittest

from analyze import SAME
from wb_diag import compare, flatten, validate_phase


class DiagnosticTests(unittest.TestCase):
    def test_should_reject_an_unobserved_move(self):
        before = [99, 100, 1000, 4, 1]
        after = [101, 200, 2000, 5, 1]
        with self.assertRaises(AssertionError):
            validate_phase(before, after, 0)
        after[4] += 1
        validate_phase(before, after, 0)
        with self.assertRaises(AssertionError):
            validate_phase(before, after, 100)

    def test_should_reject_different_fees_and_counts(self):
        row = dict.fromkeys(SAME, 1)
        row["wb_count"] = 99
        compare(row, row)
        for field in ("start", "end", "fit", "group_fees", "wb_count"):
            with self.assertRaises(AssertionError):
                compare(row, {**row, field: 0})

    def test_should_separate_inner_and_outer_rewinds(self):
        start = [12, 16, 128, 0, 0]
        filler = [23, 32, 256, 1, 1]
        items = [30, 32, 256, 2, 1]
        rewind = [36, 64, 512, 3, 2]
        nonce = [45, 64, 512, 4, 2]
        outer = [52, 64, 512, 5, 2]
        undo = [1, 0, 1, 3, 2, 1, 0]
        events = [
            dict(name=name, before=before, after=after, position=1, faults=[2, 0], undo=images)
            for name, before, after, images in (
                ("items", filler, items, None), ("rewind", items, rewind, undo),
                ("settlement", rewind, nonce, None), ("outer", nonce, outer, undo))
        ]
        row = dict(role="Prepfull", initial=start, events=events, groups=1, outer=1, paid=0,
                   close_ns=[], trial=0, wb_count=5, prefix={"items": 1}, items_ns=[50],
                   rb_ns=[25], outer_ns=15)
        case = (1, 2, 4, "tiny", 10)
        first, last = flatten(case, row, 0, False)
        self.assertEqual((first["relocations_in_rewind"], first["minflt_rewind"]), (1, 2))
        self.assertEqual((last["position"], last["rb_ns"], last["scope"]), (2, 15, "outer"))
        undo[5] = 0
        with self.assertRaises(AssertionError):
            list(flatten(case, row, 0, False))


if __name__ == "__main__":
    unittest.main()
