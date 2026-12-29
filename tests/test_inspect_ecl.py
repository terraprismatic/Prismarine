import runpy
import unittest
from pathlib import Path


card_checks = runpy.run_path(Path(__file__).resolve().parents[1] / 'scripts' / 'inspect-ecl.py')['card_checks']


class CardChecks(unittest.TestCase):
    def test_same_key_on_both_sides(self):
        ops = [(0, op, b'\x08\0\0\0SAKI1\0\0\0', 0) for op in (1044, 1043, 1044)]
        self.assertEqual(card_checks(ops), [(1043, 'SAKI1'), (1044, 'SAKI1')])

    def test_opponent_only_and_unrelated_operands(self):
        ops = [(0, 1044, b'\0' * 4 + b'TOUTETSU1', 0),
               (0, 1043, b'\0' * 4, 0),
               (0, 1044, b'\0' * 4 + b'YACHIE\x001', 0),
               (0, 99, b'\0' * 4 + b'SAKI1', 0)]
        self.assertEqual(card_checks(ops), [(1044, 'TOUTETSU1')])
