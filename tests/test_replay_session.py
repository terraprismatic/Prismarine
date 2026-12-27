from contextlib import redirect_stderr, redirect_stdout
import gzip
from io import StringIO
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, call, patch
import zipfile

from test_split_session import KEY, SCRIPTS, game, rows

session = runpy.run_path(str(SCRIPTS / 'replay-session.py'))


class ReplaySession(unittest.TestCase):
    args = ['host1.zip', 'guest1.zip', 'host2.zip', 'guest2.zip']
    matches = [dict(picks=[1, 2], rounds=[{'seed': 1}]),
               dict(picks=[3, 4], rounds=[{'seed': 2}])]

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.prepare = Mock(side_effect=[(m['picks'], m['rounds']) for m in self.matches])
        self.build = Mock(return_value=self.root)
        self.launch = Mock(side_effect=self.launch_fixture)
        self.exit_code = 0
        self.count = 2
        self.incomplete = False
        self.launcher_error = None
        mocks = patch.dict(session['trial'], prepare=self.prepare, build=self.build, launch=self.launch)
        mocks.start()
        self.addCleanup(mocks.stop)

    def launch_fixture(self, target, out, game_path, first_picks, matches, env):
        logs = out / 'logs'
        logs.mkdir()
        with zipfile.ZipFile(logs / f'{KEY}-logs-host.zip', 'w') as archive:
            archive.writestr(f'{KEY}-session.txt', 'local session')
            for seat, role in enumerate(('host', 'guest')):
                events = [dict(rows(seat)[0], launcher_error=self.launcher_error)]
                for index in range(1, self.count + 1):
                    if index > 1:
                        events.append(dict(event='match_begin', match=index))
                    events.extend(game(seat, index))
                    if seat == 1 and index == self.count and self.incomplete:
                        events.pop()
                        break
                    events.append(dict(event='rematch_ready', next=index + 1, leave=index == self.count,
                                       discarded=2, discarded_bytes=128, retained_enemies=4))
                archive.writestr(f'{KEY}-match-{role}.jsonl.gz',
                                 gzip.compress(''.join(json.dumps(r) + '\n' for r in events).encode()))
        return subprocess.CompletedProcess(['launcher'], self.exit_code)

    def invoke(self, *options):
        with redirect_stdout(StringIO()) as output:
            session['main']([*self.args, *options])
        return output.getvalue()

    def test_prepare_only_in_pair_order(self):
        self.assertIn('Prepared 2 session matches', self.invoke())
        self.assertEqual(self.prepare.call_args_list,
                         [call(Path('host1.zip'), Path('guest1.zip')), call(Path('host2.zip'), Path('guest2.zip'))])
        self.build.assert_not_called()
        self.launch.assert_not_called()

    def test_rejects_unpaired_input_before_preparing(self):
        with redirect_stderr(StringIO()) as error, self.assertRaises(SystemExit) as exit:
            session['main'](self.args[:-1])
        self.assertEqual(exit.exception.code, 2)
        self.assertIn('HOST GUEST pairs', error.getvalue())
        self.prepare.assert_not_called()

    def test_single_launch_and_real_verification_of_combined_archive(self):
        check = Mock(wraps=session['verify']['verify'])
        with patch.dict('os.environ', {'Prismarine_Unexpected': '1'}), \
                patch.dict(session['verify'], verify=check):
            output = self.invoke('--game', 'standalone', '--uncapped')
        self.build.assert_called_once()
        self.launch.assert_called_once()
        target, out, game_path, first_picks, matches, env = self.launch.call_args.args
        self.assertEqual((target, out.parent, game_path), (self.root, self.root, Path('standalone')))
        self.assertEqual((first_picks, matches), (self.matches[0]['picks'], self.matches))
        self.assertFalse(any(k.upper() == 'PRISMARINE_UNEXPECTED' for k in env))
        self.assertEqual({k: v for k, v in env.items() if k.startswith('PRISMARINE_')},
                         dict(PRISMARINE_REPLAY_SESSION='1', PRISMARINE_LOADING_TEST='playable',
                              PRISMARINE_ENEMY_ARENA='1', PRISMARINE_REPLAY_UNCAPPED='1'))
        self.assertEqual([c.kwargs for c in check.call_args_list], [{'pacing': False}] * 2)
        self.assertIn('Verified 2 session matches', output)
        self.assertIn('host rematch memory (next match 2): discarded 2 allocations / 128 bytes', output)
        self.assertIn('guest rematch memory (leave)', output)

    def test_rejects_unclean_or_incomplete_sessions(self):
        for settings, message in (
            ({'exit_code': 1}, 'non-zero exit status'),
            ({'count': 1}, 'Expected 2 matches, found 1'),
            ({'count': 3}, 'Expected 2 matches, found 3'),
            ({'incomplete': True}, 'did not complete on both seats'),
            ({'launcher_error': 'failed cleanup'}, 'failed cleanup'),
        ):
            with self.subTest(settings=settings), patch.multiple(self, **settings):
                self.prepare.side_effect = [(m['picks'], m['rounds']) for m in self.matches]
                with redirect_stderr(StringIO()) as error, self.assertRaises(SystemExit) as exit:
                    self.invoke('--game', 'standalone')
                self.assertEqual(exit.exception.code, 1)
                self.assertIn(message, error.getvalue())
