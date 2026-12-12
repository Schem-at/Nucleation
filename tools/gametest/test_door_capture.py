"""Synthetic aperture traces. No corpus or game runtime needed."""
import json
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

from run_door_capture import LONG_CASES, snapshot, summarize_long
from verify_egg_doors import compare


class ApertureTrace(unittest.TestCase):
    def measure(self, opening, budget):
        case = replace(LONG_CASES['308'], actions=(1, 21), ticks=20 + budget,
                       area=(1, 2, 3, 2, 3, 4))
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            path = root / 'frames.jsonl'
            # The door fills, briefly retracts one panel block, then closes.
            ticks = [(0, True, 0), (4, False, 4), (5, False, 3), (7, False, 4)]
            ticks.extend((20 + elapsed, clear, 0) for elapsed, clear in opening)
            with path.open('w') as stream:
                for tick, clear, count in ticks:
                    print(json.dumps(dict(tick=tick, passable=clear, panel=count, size=4)), file=stream)
            for t in (0, ticks[-1][0]):
                (root / f'frame{t}.json').write_text(json.dumps(dict(
                    blocks=[], inventories={}, entities=[['cart', 'minecart', 1, 2, 3, 0, 0, t]])))
            return summarize_long(case, path)

    def test_other_doors_do_not_affect_local_reset(self):
        area = (1, 2, 3, 2, 3, 4)
        frame = dict(blocks=[], inventories={'here': [], 'other': [], '1,2,3': []},
                     entities=[['here', 'minecart', 1, 2, 3, 0, 0, 0],
                               ['other', 'minecart', 3, 2, 3, 0, 0, 0]])
        before = snapshot(frame, area)
        self.assertEqual(set(before['inventories']), {'here', '1,2,3'})
        frame['entities'][1][2] = 5
        self.assertEqual(before, snapshot(frame, area))
        frame['entities'][0][2] = 3
        self.assertNotEqual(before, snapshot(frame, area))

    def test_reobstruction_restarts_clearance_timer(self):
        result = self.measure([(2, True), (3, False), (10, True), (2009, True)], 3000)
        close, reopen = result['strokes']
        self.assertEqual((close['first_ticks'], close['stable_ticks']), (4, 7))
        self.assertEqual((reopen['first_ticks'], reopen['stable_ticks']), (2, 10))
        self.assertEqual(result['returned_to_initial'], [dict(
            blocks=True, inventories=True, positions=True, velocities=False)])

    def test_last_tick_clearance_has_no_sustained_time(self):
        stroke = self.measure([(19, True)], 19)['strokes'][1]
        self.assertEqual(stroke['first_ticks'], 19)
        self.assertIsNone(stroke['stable_ticks'])

    def test_timeout_while_blocked_has_no_time(self):
        stroke = self.measure([(3000, False)], 3000)['strokes'][1]
        self.assertIsNone(stroke['first_ticks'])
        self.assertIsNone(stroke['stable_ticks'])

    def test_truncated_capture_is_an_error(self):
        with self.assertRaisesRegex(ValueError, 'stopped before sustained'):
            self.measure([(10, True), (2008, True)], 3000)


class SeededComparison(unittest.TestCase):
    def test_cart_identity_and_nonfinite_velocity(self):
        kind = 'minecraft:chest_minecart'
        ids = {}
        actual = [0, True, [], [[7, kind, [1, 2, 3], [0, 'NaN', 0]]], {'7': [[1, 'egg', 2]]}]
        row = dict(tick=0, passable=True, blocks=[], entities=[['a', kind, 1, 2, 3, 0, float('nan'), 0]],
                   inventories={'a': [[1, 'minecraft:egg', 2]]})
        self.assertEqual(compare(0, actual, row, ids, set(), set()), 0)
        self.assertEqual(ids, {7: 'a'})
        actual[3][0][3][1] = 0
        with self.assertRaisesRegex(AssertionError, 'velocity'):
            compare(0, actual, row, ids, set(), set())

    def test_only_logged_lays_can_shift_horizontally(self):
        kind = 'minecraft:item'
        actual = [5, True, [], [[3, kind, [0.0049, 0, 0], [0, 0, 0]]], {}]
        row = dict(tick=5, passable=True, blocks=[], entities=[['b', kind, 0, 0, 0, 0, 0, 0]], inventories={})
        with self.assertRaisesRegex(AssertionError, 'unmatched'):
            compare(5, actual, row, {}, set(), set())
        self.assertEqual(compare(5, actual, row, {}, set(), {5}), 0.0049)
        actual[3][0][2][1] = 0.001
        with self.assertRaisesRegex(AssertionError, 'position'):
            compare(5, actual, row, {}, set(), {5})


if __name__ == '__main__':
    unittest.main()
