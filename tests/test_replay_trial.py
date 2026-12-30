import gzip
import io
import json
import runpy
import tempfile
import unittest
import zipfile
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import Mock, patch

replay = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/replay-trial.py"))


class MovementVariation(unittest.TestCase):
    def test_changes_only_first_round_horizontal_input_in_range(self):
        padding = [[0, 0]] * 2
        tape = [dict(inputs=padding + [[4, 0x5f], [5, 0xab], [6, 0]]),
                dict(inputs=[[7, 0]])]
        replay["hold_p2_direction"](tape, 1, 4, "right")
        self.assertEqual(tape[0]["inputs"], [[0, 0], [0, 128], [4, 0x9f], [5, 0xab], [6, 0]])
        self.assertEqual(tape[1]["inputs"], [[7, 0]])

    def test_down_preserves_horizontal_focus_and_attacks(self):
        tape = [dict(inputs=[[1, 27], [2, 0x5f], [3, 27], [4, 27]])]
        replay["hold_p2_direction"](tape, 2, 4, "right")
        replay["hold_p2_direction"](tape, 1, 3, "down")
        self.assertEqual(tape[0]["inputs"], [[1, 27], [2, 0x6f], [3, 0xab], [4, 0x9b]])

    def test_rejects_invalid_range_before_editing(self):
        tape = [dict(inputs=[[2, 3]])]
        for bounds in ((-1, 1), (0, 2), (1, 1), (1, 0)):
            with self.subTest(bounds=bounds), self.assertRaises(ValueError):
                replay["hold_p2_direction"](tape, *bounds, "right")
        self.assertEqual(tape[0]["inputs"], [[2, 3]])

    def test_release_focus_only_for_selected_updates(self):
        tape = [dict(inputs=[[1, 27], [2, 27], [3, 27]])]
        replay["hold_p2_direction"](tape, 1, 2, "right", unfocus=True)
        self.assertEqual(tape[0]["inputs"], [[1, 27], [2, 147], [3, 27]])


class PrefixReplay(unittest.TestCase):
    seed = [1, 2, 3, 4]
    picks = [dict(character=12, card=0), dict(character=11, card=0)]
    masks = [[0, 0], [7, 9], [2, 4]]

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        output = redirect_stdout(io.StringIO())
        output.__enter__()
        self.addCleanup(output.__exit__, None, None, None)

    def rows(self, seat, *, count=3, delay=1, ticks=36000, finish=None):
        players = [[p['character'], p['card'], 0, 0] for p in self.picks]
        yield dict(event='trial_log', role=replay['ROLES'][seat], match_id='0123456789abcdef')
        yield dict(event='network_start', seat=seat, bridge=True, frame=90, round=1,
                   score=[0, 0], seed=self.seed, picks=self.picks, equipped_cards=[10, 11],
                   enemy_ids=[1, 2], initial=dict(players=players), human_p1=False,
                   delay=delay, ticks=ticks, rules=replay['TRIAL_RULES'])
        for i, pair in enumerate(self.masks):
            worlds = [dict(frame=91+i, players=players, inputs=pair, hash=f'world-{i}',
                           ecl=f'script-{i}')] if i < count else []
            j = i + delay
            yield dict(event='network_tick', index=i, depths=[0, 0], worlds=worlds,
                       submitted=self.masks[j][seat] if j < len(self.masks) else 0)
        if finish is None:
            yield dict(event='network_error', frame=94, reason='source interrupted')
        else:
            yield dict(event='confirmed_knockout', matched=finish, worlds=[], motion=[8])

    @staticmethod
    def encode(rows):
        return ''.join(json.dumps(row) + '\n' for row in rows).encode()

    def source(self, host=None, guest=None):
        logs = []
        for seat, rows in enumerate((host, guest)):
            path = self.root / f'source-{seat}.jsonl'
            path.write_bytes(self.encode(self.rows(seat) if rows is None else rows))
            logs.append(path)
        return logs

    def output(self, host=None, guest=None):
        archive = self.root / 'combined.zip'
        with zipfile.ZipFile(archive, 'w') as bundle:
            for seat, rows in enumerate((host, guest)):
                if rows is None:
                    rows = self.rows(seat, delay=0, ticks=122)
                role = replay['ROLES'][seat]
                bundle.writestr(f'rerun-match-{role}.jsonl.gz', gzip.compress(self.encode(rows)))
        return archive

    def test_only_shared_finalized_masks_and_no_victory(self):
        host = self.rows(0, finish=2)
        guest = self.rows(1, count=2, finish=2)
        picks, tape, _ = replay['prepare_prefix'](*self.source(host, guest), 2)
        self.assertEqual(picks, self.picks)
        self.assertEqual(tape, [dict(seed=self.seed, inputs=self.masks[:2], victory=[])])
        for n in (3, 0, -1, replay['MAX_PREFIX'] + 1):
            with self.subTest(n=n), self.assertRaises(ValueError):
                replay['prepare_prefix'](*self.source(self.rows(0, finish=2), self.rows(1)), n)

    def test_delayed_profile_keeps_tape_and_checks_delay_and_submission_cutoff(self):
        paths = self.source()
        _, control, source = replay['prepare_prefix'](*paths, 3)
        _, delayed, _ = replay['prepare_prefix'](*paths, 3, input_delay=1)
        self.assertEqual(delayed, control)
        for delay, ticks in ((0, 123), (1, 123), (1, 122)):
            archive = self.output(*(self.rows(i, delay=delay, ticks=ticks) for i in range(2)))
            if delay == 1 and ticks == 122:
                replay['compare_prefix'](archive, source, 1)
            else:
                with self.assertRaisesRegex(ValueError, 'requested prefix tape'):
                    replay['compare_prefix'](archive, source, 1)
        self.masks = [[1, 0], [7, 9], [2, 4]]
        paths = self.source(*(self.rows(i, delay=0) for i in range(2)))
        with self.assertRaisesRegex(ValueError, 'opening inputs'):
            replay['prepare_prefix'](*paths, 3, input_delay=1)

    def test_profile_timing_options_are_scoped_and_not_inherited(self):
        options = dict(PRISMARINE_REPLAY_DELAY='1', PRISMARINE_REPLAY_LATENCY_MS='25')
        with patch.dict(replay['os'].environ, options, clear=True):
            self.assertEqual(replay['replay_env'](), {})
            self.assertEqual(replay['replay_env'](profile=True, latency_ms=25, input_delay=1),
                             dict(options, PRISMARINE_REPLAY_PROFILE='1'))
        for flags in (['--input-delay', '1'], ['--latency-ms', '25'],
                      ['--profile', '--game', '.', '--input-delay', '1'],
                      ['--profile', '--game', '.', '--latency-ms', '76'],
                      ['--profile', '--game', '.', '--latency-ms', '0', '--no-added-latency']):
            with self.subTest(flags=flags), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as ex:
                replay['main'](['missing-host', 'missing-guest', *flags])
            self.assertEqual(ex.exception.code, 2)

    def test_guest_latency_environment_validates_direct_calls(self):
        env = replay['replay_env']
        for options, message in (
            (dict(profile=True, guest_latency_ms=0), 'requires --latency-ms'),
            (dict(latency_ms=0, guest_latency_ms=75), 'requires --latency-ms and --profile'),
            (dict(profile=True, latency_ms=0, guest_latency_ms=-1), 'Invalid guest latency'),
            (dict(profile=True, latency_ms=0, guest_latency_ms=76), 'Invalid guest latency'),
            (dict(profile=True, latency_ms=0, guest_latency_ms=75, no_added_latency=True),
             'conflicting latency'),
        ):
            with self.subTest(options=options), self.assertRaisesRegex(ValueError, message):
                env(**options)
        with self.assertRaisesRegex(ValueError, '--guest-latency-ms requires --prefix'):
            replay['run'](self.root, [], [], profile=True, latency_ms=0, guest_latency_ms=75)

    def test_cli_guest_latency_requires_explicit_base_and_paced_profiled_prefix(self):
        required = '--guest-latency-ms requires --latency-ms, --profile and --prefix'
        for flags, guest_ms, message in (
            (['--profile', '--prefix', '2'], '0', required),
            (['--profile', '--prefix', '2', '--no-added-latency'], '0', required),
            (['--prefix', '2', '--latency-ms', '0'], '75', required),
            (['--profile', '--latency-ms', '0'], '75', required),
            (['--profile', '--prefix', '2', '--latency-ms', '0', '--uncapped'], '75',
             '--profile cannot be combined with --uncapped'),
            (['--profile', '--prefix', '2', '--latency-ms', '0'], '-1', 'invalid choice'),
            (['--profile', '--prefix', '2', '--latency-ms', '0'], '76', 'invalid choice'),
        ):
            with self.subTest(flags=flags, guest_ms=guest_ms), redirect_stderr(io.StringIO()) as error:
                with self.assertRaises(SystemExit) as ex:
                    replay['main'](['missing-host', 'missing-guest', '--game', str(self.root),
                                    *flags, '--guest-latency-ms', guest_ms])
                self.assertEqual(ex.exception.code, 2)
                self.assertIn(message, error.getvalue())

    def test_stall_seat_and_scheduler_environment(self):
        inherited = dict(prismarine_replay_stall_seat='guest',
                         PRISMARINE_REPLAY_SCHEDULER='legacy', KEEP='1')
        profile_env = dict(KEEP='1', PRISMARINE_REPLAY_PROFILE='1')
        with patch.dict(replay['os'].environ, inherited, clear=True):
            self.assertEqual(replay['replay_env'](), dict(KEEP='1'))
            self.assertEqual(replay['replay_env'](profile=True), profile_env)
            for seat in ('host', 'guest'):
                with self.subTest(seat=seat):
                    self.assertEqual(replay['replay_env'](profile=True, stall_seat=seat),
                                     dict(profile_env, PRISMARINE_REPLAY_STALL_SEAT=seat))
            for scheduler in ('legacy', 'pump', 'balanced'):
                with self.subTest(scheduler=scheduler):
                    self.assertEqual(replay['replay_env'](profile=True, scheduler=scheduler),
                                     dict(profile_env, PRISMARINE_REPLAY_SCHEDULER=scheduler))
        for option in ('stall_seat', 'scheduler'):
            with self.subTest(option=option), self.assertRaisesRegex(ValueError, 'Invalid replay'):
                replay['replay_env'](profile=True, **{option: 'invalid'})

    def test_cli_scopes_stall_seat_and_scheduler_to_paced_profiled_prefix(self):
        game = ['--game', str(self.root)]
        for flag, value in (('--stall-seat', 'guest'), ('--scheduler', 'pump')):
            for flags, message in (
                (['--profile', flag, value], f'{flag} requires --profile and --prefix'),
                (['--prefix', '2', flag, value], f'{flag} requires --profile and --prefix'),
                (['--profile', '--prefix', '2', '--uncapped', flag, value],
                 '--profile cannot be combined with --uncapped'),
                (['--profile', '--prefix', '2', flag, 'invalid'], 'invalid choice'),
            ):
                with self.subTest(flags=flags), redirect_stderr(io.StringIO()) as error:
                    with self.assertRaises(SystemExit) as ex:
                        replay['main'](['missing-host', 'missing-guest', *game, *flags])
                    self.assertEqual(ex.exception.code, 2)
                    self.assertIn(message, error.getvalue())

    def test_cli_passes_explicit_overrides_to_launch_only(self):
        args = [*map(str, self.source()), '--prefix', '2', '--game', str(self.root), '--profile']
        launch = Mock()
        build = Mock(return_value=self.root)
        archive = self.output()
        inherited = dict(PRISMARINE_REPLAY_STALL_SEAT='guest', PRISMARINE_REPLAY_SCHEDULER='legacy',
                         prismarine_replay_guest_latency_ms='12')
        with patch.dict(replay['os'].environ, inherited, clear=True), \
                patch.dict(replay['run'].__globals__, build=build, launch=launch,
                           archive_path=Mock(return_value=archive), compare_prefix=Mock(),
                           runpy=Mock(**{'run_path.return_value': {'report': Mock()}})), \
                patch.dict(replay['verify'], verify=Mock()):
            replay['main'](args)
            replay['main']([*args, '--stall-seat', 'host', '--scheduler', 'balanced'])
            replay['main']([*args, '--latency-ms', '25', '--guest-latency-ms', '0'])
            replay['main']([*args, '--latency-ms', '0', '--guest-latency-ms', '75'])
        self.assertEqual([call.kwargs['env'] for call in build.call_args_list], [{}] * 4)
        self.assertEqual([call.args[-1] for call in launch.call_args_list], [
            dict(PRISMARINE_REPLAY_PROFILE='1'),
            dict(PRISMARINE_REPLAY_PROFILE='1', PRISMARINE_REPLAY_STALL_SEAT='host',
                 PRISMARINE_REPLAY_SCHEDULER='balanced'),
            dict(PRISMARINE_REPLAY_PROFILE='1', PRISMARINE_REPLAY_LATENCY_MS='25',
                 PRISMARINE_REPLAY_GUEST_LATENCY_MS='0'),
            dict(PRISMARINE_REPLAY_PROFILE='1', PRISMARINE_REPLAY_LATENCY_MS='0',
                 PRISMARINE_REPLAY_GUEST_LATENCY_MS='75'),
        ])

    def test_interrupted_source_only_checks_requested_prefix(self):
        guest = list(self.rows(1))
        guest[4]['worlds'][0]['hash'] = 'different'
        paths = self.source(guest=guest)
        replay['prepare_prefix'](*paths, 2)
        with self.assertRaisesRegex(ValueError, 'Source disagrees'):
            replay['prepare_prefix'](*paths, 3)
        guest[3]['worlds'][0]['inputs'] = [7, 0]
        with self.assertRaisesRegex(ValueError, 'Incorrect confirmed controls'):
            replay['prepare_prefix'](*self.source(guest=guest), 2)

    def test_prefix_requires_matching_replayable_setup(self):
        guest = list(self.rows(1))
        guest[0]['match_id'] = 'f' * 16
        with self.assertRaisesRegex(ValueError, 'same match'):
            replay['prepare_prefix'](*self.source(guest=guest), 2)
        guest = list(self.rows(1))
        guest[1]['seed'] = [1, 2, 5, 6]
        with self.assertRaisesRegex(ValueError, 'Different seed'):
            replay['prepare_prefix'](*self.source(guest=guest), 2)
        host, guest = list(self.rows(0)), list(self.rows(1))
        host[1]['rules'] = guest[1]['rules'] = dict(replay['TRIAL_RULES'], minutes=3)
        with self.assertRaisesRegex(ValueError, 'stock private-trial rules'):
            replay['prepare_prefix'](*self.source(host, guest), 2)

    def test_output_checks_both_seats_through_n_not_the_tail(self):
        _, _, source = replay['prepare_prefix'](*self.source(), 2)
        host = list(self.rows(0, delay=0, ticks=122))
        guest = list(self.rows(1, delay=0, ticks=122))
        guest[4]['worlds'][0]['hash'] = 'tail differs'
        replay['compare_prefix'](self.output(host, guest), source)
        for seat, rows, role in ((0, host, 'host'), (1, guest, 'guest')):
            world = rows[3]['worlds'][0]
            for field, value, reason in (('hash', 'wrong', 'world differs'),
                                         ('ecl', 'wrong', 'script state differs'),
                                         ('inputs', [1, 2], 'inputs differ')):
                with self.subTest(seat=seat, field=field):
                    saved, world[field] = world[field], value
                    with self.assertRaisesRegex(ValueError, f'{role} round 1 update 2.*{reason}'):
                        replay['compare_prefix'](self.output(host, guest), source)
                    world[field] = saved
        short = self.output(guest=self.rows(1, count=1, delay=0, ticks=122))
        with self.assertRaisesRegex(ValueError, 'guest finalized only 1 of 2'):
            replay['compare_prefix'](short, source)

    def test_cli_dry_run_and_launch_arguments(self):
        paths = self.source()
        args = [*map(str, paths), '--prefix', '2']
        run = Mock()
        with patch.dict(replay['main'].__globals__, run=run):
            replay['main'](args)
            run.assert_not_called()
            replay['main']([*args, '--game', str(self.root), '--profile', '--no-added-latency'])
        self.assertEqual(run.call_args.args, (self.root, self.picks,
                         [dict(seed=self.seed, inputs=self.masks[:2], victory=[])], None))
        self.assertTrue(run.call_args.kwargs['profile'])
        self.assertTrue(run.call_args.kwargs['no_added_latency'])
        self.assertEqual(len(run.call_args.kwargs['prefix_source']), 2)

    def test_run_rejects_output_that_agrees_between_seats_but_not_with_source(self):
        picks, tape, source = replay['prepare_prefix'](*self.source(), 2)
        sides = [list(self.rows(seat, delay=0, ticks=122)) for seat in (0, 1)]
        for rows in sides:
            rows[3]['worlds'][0]['hash'] = 'same wrong result'
        archive = self.output(*sides)
        launch = Mock()
        verify_pair = Mock()
        with patch.dict(replay['run'].__globals__, build=Mock(return_value=self.root),
                        launch=launch, archive_path=Mock(return_value=archive)), \
                patch.dict(replay['verify'], verify=verify_pair):
            with self.assertRaisesRegex(ValueError, 'host round 1 update 2.*world differs'):
                replay['run'](self.root, picks, tape, prefix_source=source)
        launch.assert_called_once()
        verify_pair.assert_called_once_with(archive, archive, None, True)

    def test_cli_rejects_variations_before_reading(self):
        flags = (['--p2-right', '0', '1'], ['--p2-down', '0', '1'], ['--p2-unfocus'],
                 ['--loading-test', 'playable'], ['--post-match', 'neutral'])
        for flag in flags:
            with self.subTest(flag=flag), redirect_stderr(io.StringIO()) as error:
                with self.assertRaises(SystemExit) as exit_ctx:
                    replay['main'](['missing-host', 'missing-guest', '--prefix', '2', *flag])
                self.assertEqual(exit_ctx.exception.code, 2)
                self.assertIn('--prefix cannot be combined', error.getvalue())


if __name__ == "__main__":
    unittest.main()
