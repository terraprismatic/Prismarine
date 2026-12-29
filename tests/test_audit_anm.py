import runpy
import struct
import unittest
from pathlib import Path


scan = runpy.run_path(Path(__file__).resolve().parents[1] / 'scripts' / 'audit-anm.py')['scan']


def instruction(op, *args, mask=0):
    return struct.pack(f'<HHhH{len(args)}i', op, 8 + 4 * len(args), 0, mask, *args)


def archive(*scripts):
    data = bytearray(64 + 8 * len(scripts))
    struct.pack_into('<IHH', data, 0, 8, 0, len(scripts))
    for i, script in enumerate(scripts):
        struct.pack_into('<iI', data, 64 + 8 * i, -1, len(data))
        data.extend(script + instruction(0xffff))
    return bytes(data)


class AnimationDependencies(unittest.TestCase):
    def test_510_propagates_rng_through_literal_children_and_loops(self):
        scripts = scan(archive(instruction(500, 1),
                               instruction(510, 2, 0, 0, mask=6) + instruction(200, 0, 0),
                               instruction(122, 1)))
        self.assertEqual(scripts[0]['rng_scripts'], [2])
        self.assertEqual(scripts[1]['jumps'][0]['rng_launch_offsets'], [0])

    def test_effect_ids_and_masked_targets_are_not_script_ordinals(self):
        parent = (instruction(508, 1) + instruction(508, 1, mask=1)
                  + instruction(510, 1, 0, 0, mask=1) + instruction(507, 1)
                  + instruction(509))
        script = scan(archive(parent, instruction(122, 1)))[0]
        self.assertEqual([e['effect'] for e in script['effects']], [1, None])
        self.assertEqual([c['child'] for c in script['children']], [None])
        self.assertEqual(script['rng_scripts'], [])
