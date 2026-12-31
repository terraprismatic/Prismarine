import io
import json
import runpy
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path


verifier = runpy.run_path(str(Path(__file__).parents[1] / 'scripts/verify-versus.py'))


def ticks(count):
    return [dict(event='network_tick', index=i, submitted=0, worlds=[], depths=[0, 0],
                 interval_us=20_000, total_us=5_000, checkpoint_us=2_000,
                 previous_forward_us=9_000) for i in range(count)]


class PacingWindow(unittest.TestCase):
    def report(self, rows, *, complete=False):
        start = dict(event='network_start', seat=0, bridge=True,
                     initial={'players': [[0, 0, 0, 0]]})
        finish = [dict(event='network_complete', worlds=[], interval_us=999_999),
                  dict(event='replay_end', result={'Ok': None})] if complete else []
        with tempfile.TemporaryDirectory() as folder, redirect_stdout(io.StringIO()) as output:
            path = Path(folder) / 'host.jsonl'
            path.write_text(''.join(json.dumps(row) + '\n' for row in [start, *rows, *finish]),
                            encoding='utf8')
            list(verifier['rounds'](path, 0, pacing=True, allow_interrupted=not complete))
        return output.getvalue()

    def test_slowest_window_aligns_work_and_rewinds_with_previous_poll(self):
        rows = ticks(62)
        rows[0].update(interval_us=999_999, previous_forward_us=999_999)
        rows[1].update(interval_us=10_000, total_us=8_000, checkpoint_us=5_000,
                       previous_forward_us=1_000)
        rows[60].update(total_us=8_000, checkpoint_us=3_000, depths=[4, 0])
        rows[61].update(interval_us=32_000, previous_forward_us=15_000,
                        total_us=40_000, checkpoint_us=30_000, depths=[5, 0])
        output = self.report(rows, complete=True)
        self.assertIn('61 intervals', output)
        self.assertIn('worst 32.00 ms after update 61 (rewind 4)', output)
        self.assertIn('updates 2-61   mean interval_us 20200.00'
                      '   mean observer total_us 5100.00   mean outside observer_us 15100.00'
                      '   mean checkpoint_us 2066.67   mean previous_forward_us 9100.00'
                      '   mean residual after forward_us 6000.00   1 rewinds', output)

    def test_draw_uses_next_tick_and_bridge_is_part_of_previous_observer_total(self):
        rows = ticks(62)
        for row in rows:
            row.update(previous_draw_us=2_000, bridge_us=1_000)
        rows[1].update(interval_us=10_000, previous_draw_us=99_999, bridge_us=1_600)
        rows[61].update(interval_us=32_000, previous_draw_us=3_200, bridge_us=99_999)
        output = self.report(rows)
        self.assertIn('updates 2-61', output)
        self.assertIn('mean residual after forward_us 6200.00', output)
        self.assertIn('mean previous_draw_us 2020.00   mean bridge_us 1010.00'
                      '   mean residual after forward and draw_us 4180.00', output)

    def test_draw_and_bridge_availability_are_independent(self):
        rows = ticks(61)
        for row in rows:
            row.update(previous_draw_us=0, bridge_us=1_000)
        del rows[59]['bridge_us']
        output = self.report(rows)
        self.assertIn('mean previous_draw_us 0.00   mean bridge_us unavailable'
                      '   mean residual after forward and draw_us 6000.00', output)

        rows[59]['bridge_us'] = 1_000
        rows[60]['previous_draw_us'] = None
        output = self.report(rows)
        self.assertIn('mean previous_draw_us unavailable   mean bridge_us 1000.00'
                      '   mean residual after forward and draw_us unavailable', output)

        rows[60]['previous_draw_us'] = 0
        del rows[60]['previous_forward_us']
        output = self.report(rows)
        self.assertIn('mean previous_draw_us 0.00   mean bridge_us 1000.00'
                      '   mean residual after forward and draw_us unavailable', output)

    def test_gap_and_terminal_event_do_not_supply_a_complete_window(self):
        rows = ticks(62)
        del rows[30]['interval_us']
        output = self.report(rows, complete=True)
        self.assertIn('60 intervals', output)
        self.assertIn('no complete window', output)

    def test_missing_fields_are_not_zero_and_do_not_change_window_choice(self):
        rows = ticks(62)
        rows[61]['interval_us'] = 32_000
        del rows[61]['previous_forward_us']
        rows[60]['checkpoint_us'] = None
        output = self.report(rows)
        self.assertIn('updates 2-61', output)
        self.assertIn('mean observer total_us 5000.00   mean outside observer_us 15200.00', output)
        self.assertIn('mean checkpoint_us unavailable   mean previous_forward_us unavailable'
                      '   mean residual after forward_us unavailable', output)
        del rows[60]['total_us']
        rows[60]['checkpoint_us'] = 0
        rows[61]['previous_forward_us'] = 0
        output = self.report(rows)
        self.assertIn('mean observer total_us unavailable   mean outside observer_us unavailable', output)
        self.assertIn('mean checkpoint_us 1966.67   mean previous_forward_us 8850.00'
                      '   mean residual after forward_us unavailable', output)


if __name__ == '__main__':
    unittest.main()
