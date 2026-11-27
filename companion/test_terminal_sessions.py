import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

from service import Responses, Service, Store
from terminal_sessions import TOOL, TerminalError, Terminals


def args(action, **values):
    return {**dict.fromkeys(TOOL['parameters']['required']), 'action':action, **values}


@unittest.skipUnless(shutil.which('tmux'), 'tmux is required for persistent terminal tests')
class TerminalTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.terminals = self.manager()
        self.addCleanup(self.stop_server)
        self.cancel = threading.Event()

    def manager(self):
        return Terminals(self.home, lambda path: self.home if path == '~' else Path(path))

    def stop_server(self):
        self.terminals.tmux('kill-server', check=False)

    def play(self, action, request='request', **fields):
        return self.terminals.dispatch(args(action, **fields), request, self.cancel)

    def wait(self, action, text, **fields):
        deadline = time.monotonic() + 9
        while time.monotonic() < deadline:
            reply = self.play(action, **fields)
            if text in reply:
                return reply
            time.sleep(.08)
        self.fail(f'Waiting for {text!r}, got {reply!r}.')

    def test_command_survives_client_reconstruction_and_duplicate_runs_once(self):
        marker = self.home / 'runs'
        command = ['/usr/bin/python3', '-c',
                   'from pathlib import Path; p=Path("runs"); p.open("a").write("once\\n"); print("task output")']
        result = self.play('run', topic='tests', argv=command)
        self.assertIn('finished with exit status 0', result)
        self.assertIn('task output', result)
        self.terminals = self.manager()
        duplicate = self.play('run', topic='tests', argv=command)
        self.assertIn('already recorded', duplicate)
        self.wait('status', 'finished with exit status 0', topic='tests')
        self.assertIn('task output', self.play('output'))
        self.assertEqual(marker.read_text(), 'once\n')
        self.assertTrue(any('tests' in notice for notice in self.terminals.notices()))

    def test_dropped_launch_acknowledgement_uses_the_original_session(self):
        launch = self.terminals.launch
        applied = []

        def lost_reply(identifier, folder):
            applied.append(identifier)
            launch(identifier, folder)
            raise TerminalError('Synthetic lost reply')

        with patch.object(self.terminals, 'launch', side_effect=lost_reply):
            self.assertIn('finished with exit status 0', self.play('run', topic='one start', argv=['/usr/bin/true']))
        self.wait('status', 'finished with exit status 0')
        self.assertEqual(len(applied), 1)

    def test_interactive_prompt_hands_keyboard_to_user_and_back(self):
        command = ['/usr/bin/python3', '-c', 'print("got", input("Continue [y/n]? "), flush=True)']
        self.play('run', topic='review build', argv=command)
        self.wait('status', 'waiting for input')
        self.assertEqual([row['topic'] for row in self.terminals.attention()], ['review build'])
        original = subprocess.run

        def run(argv, **kwargs):
            if argv[0] == 'des-ui-ctl':
                self.assertEqual(argv[1], 'companion-terminal')
                self.assertTrue(argv[2].startswith('des-agent-'))
                return subprocess.CompletedProcess(argv, 0, b'ok\n', b'')
            return original(argv, **kwargs)

        with (patch('terminal_sessions.subprocess.run', side_effect=run),
              patch.object(self.terminals, 'attached', return_value=['test-client'])):
            self.assertIn('You have the keyboard', self.play('takeover'))
        with self.assertRaisesRegex(TerminalError, 'have the keyboard'):
            self.play('input', text='y')
        self.assertIn('has the keyboard', self.play('handback'))
        self.assertIn('Sent', self.play('input', text='y'))
        self.wait('status', 'finished with exit status 0')
        self.assertIn('got y', self.play('output'))

    def test_sensitive_prompt_requires_the_live_keyboard(self):
        self.play('run', topic='login needed', argv=['/usr/bin/python3', '-c', 'input("Password: ")'])
        self.wait('status', 'waiting for input')
        with self.assertRaisesRegex(TerminalError, 'needs your input'):
            self.play('input', text='do not send')
        self.assertIn('waiting for input', self.play('status'))

    def test_quick_command_output_does_not_include_previous_command(self):
        self.play('run', argv=['/usr/bin/printf', 'first output\n'])
        reply = self.play('run', argv=['/usr/bin/printf', 'second output\n'])
        self.assertIn('finished with exit status 0', reply)
        self.assertIn('second output', reply)
        self.assertNotIn('first output', reply)

    def test_coding_approval_notifies_desktop_and_voice_before_takeover(self):
        class Voice:
            def __init__(self, emit, transcript):
                self.announcements = []
                self.available = False

            def start(self, *args, **kwargs):
                pass

            def stop(self, reason):
                pass

            def announce_terminal_attention(self, message):
                if not self.available:
                    return False
                self.announcements.append(message)
                return True

        now = 5
        events = []
        service = Service(Store(self.home / 'state'), events.append, environment_key='fixture',
                          voice_factory=Voice, clock=lambda: now)
        self.addCleanup(service.close)
        service.terminals = self.terminals
        service.command({'type':'configure', 'enabled':True, 'desktop_enabled':True})
        service.command({'type':'voice_start', 'id':12})
        screen = 'Would you like to run the following command?\n1. Yes, proceed (y)\n2. No\n'
        command = ['/usr/bin/python3', '-c', f'input({screen!r})']
        self.assertIn('Queued', self.play('run', argv=command, topic='project tests'))
        self.wait('status', 'Offer to open the live terminal')
        service.pump()
        notice = [event['text'] for event in events if event['type'] == 'terminal_attention']
        self.assertEqual(len(notice), 1)
        self.assertIn('project tests', notice[0])
        self.assertIn('waiting for your approval', notice[0])
        self.assertEqual(service.voice.announcements, [])
        now += 1
        service.voice.available = True
        service.pump()
        now += 1
        service.pump()
        self.assertEqual(len(service.voice.announcements), 1)
        self.assertEqual(len([event for event in events if event['type'] == 'terminal_attention']), 1)
        with self.assertRaisesRegex(TerminalError, 'needs your input'):
            self.play('input', text='y')

    def test_installed_coding_tools_keep_independent_sessions(self):
        for name in ('codex', 'claude'):
            executable = self.home / name
            executable.write_text(
                '#!/usr/bin/python3\n'
                'import sys\n'
                'print("initial:", sys.argv[-1], flush=True)\n'
                'while True:\n'
                '    print("follow-up:", input(), flush=True)\n'
            )
            executable.chmod(0o700)
        with patch.dict(os.environ, {'PATH':str(self.home) + os.pathsep + os.environ['PATH']}):
            self.play('code', agent='codex', topic='build logs', text='Review logs', request='codex')
            self.wait('output', 'initial: Review logs', topic='build logs')
            self.play('code', agent='claude', topic='release notes', text='Review changes', request='claude')
            self.wait('output', 'initial: Review changes', topic='release notes')
            self.assertIn('Sent', self.play('input', topic='build logs', text='Check the timeout', request='first'))
            self.wait('output', 'follow-up: Check the timeout')
            self.assertIn('Sent', self.play('input', text='Check the warnings', request='second'))
            self.wait('output', 'follow-up: Check the warnings')
            self.assertNotIn('Check the timeout', self.play('output', topic='release notes'))
            self.assertIn('build logs', self.play('list'))
            self.assertIn('release notes', self.play('list'))

    def test_followups_choose_named_work_and_ask_when_a_folder_is_ambiguous(self):
        self.play('run', topic='build logs', argv=['/usr/bin/true'], request='logs')
        self.wait('status', 'finished with exit status 0', topic='build logs')
        self.play('run', topic='release tests', argv=['/usr/bin/true'], request='tests')
        self.wait('status', 'finished with exit status 0', topic='release tests')

        self.assertIn('build logs', self.play('status', topic='the logs build job'))
        self.assertIn('build logs', self.play('status'))
        with self.assertRaisesRegex(TerminalError, 'Several terminals match'):
            self.play('status', folder=str(self.home))

    def test_stop_interrupts_the_command_without_closing_the_session(self):
        self.play('run', argv=['/usr/bin/sleep','30'], topic='long test')
        self.wait('status', 'running')
        self.assertIn('Requested a stop', self.play('stop'))
        self.wait('status', 'stopped')
        row = self.terminals.recent(args('status'))
        self.assertTrue(self.terminals.exists(row['id']))
        self.assertIn('Closed', self.play('close'))
        self.assertFalse(self.terminals.exists(row['id']))

    def test_terminal_voice_waits_for_shell_authorization(self):
        class Voice:
            def __init__(self, emit, transcript):
                self.transcript = transcript
                self.outputs = []

            def start(self, *inputs, **options):
                self.options = options

            def desktop_result(self, identifier, result, *, followup=False):
                self.outputs.append((identifier, result, followup))

            def stop(self, reason):
                pass

        events = []
        service = Service(Store(self.home / 'state'), events.append, environment_key='fixture', voice_factory=Voice)
        self.addCleanup(service.close)
        service.terminals = self.terminals
        service.command({'type':'configure', 'enabled':True, 'desktop_enabled':True})
        service.command({'type':'voice_start', 'id':12})
        self.assertIn(TOOL, service.voice.options['tools'])
        service.voice.transcript('user', 'Run a simple test command')
        service.voice.options['desktop']({'name':TOOL['name'], 'call_id':'start',
            'arguments':json.dumps(args('run', topic='voice test', argv=['/usr/bin/printf','voice fixture']))})
        service.pump()
        request = next(event for event in events if event['type'] == 'project_request')
        self.assertIn('No Des terminals', self.play('list'))
        service.command({'type':'project_authorized', 'task':request['task'], 'allowed':True})
        deadline = time.monotonic() + 4
        while not service.voice.outputs and time.monotonic() < deadline:
            service.pump()
            time.sleep(.05)
        summary = service.voice.outputs[0][1]
        self.assertIn('finished with exit status 0', summary)
        self.assertIn('voice fixture', summary)
        service.command({'type':'voice_stop'})
        self.wait('output', 'voice fixture')


class ToolTests(unittest.TestCase):
    def test_chat_and_voice_share_the_catalog_and_authorized_terminal_context(self):
        class Voice:
            def __init__(self, emit, transcript):
                pass

            def start(self, context, instructions, key, model, **options):
                self.tools = options['tools']
                self.instructions = instructions

            def stop(self, reason):
                pass

        with tempfile.TemporaryDirectory() as folder:
            service = Service(Store(Path(folder)), lambda event: None,
                              environment_key='fixture', voice_factory=Voice)
            try:
                service.command({'type':'configure','enabled':True,'desktop_enabled':True})
                with service.terminals.db() as db:
                    db.execute("INSERT INTO sessions(id,folder,topic,agent,touched) VALUES(?,?,?,?,?)",
                               ('fixture-private-id', folder, 'test failures', 'codex', time.time()))
                chat = Responses.body('model', service.instructions(True), [], desktop=True)
                service.command({'type':'voice_start','id':12})
                self.assertEqual(chat['tools'], service.voice.tools)
                self.assertEqual(chat['instructions'], service.voice.instructions)
                for channel in (chat['instructions'], service.voice.instructions):
                    self.assertIn('test failures', channel)
                    self.assertNotIn('fixture-private-id', channel)
                self.assertNotIn('test failures', service.instructions())
            finally:
                service.close()

    def test_terminal_tool_only_appears_with_desktop_actions(self):
        self.assertNotIn('tools', Responses.body('model', 'instructions', []))
        self.assertIn(TOOL, Responses.body('model', 'instructions', [], desktop=True)['tools'])
        result = Responses.extract({'status':'completed', 'output':[
            {'type':'function_call', 'name':TOOL['name'], 'call_id':'fixture',
             'arguments':json.dumps(args('status'))}
        ]})
        self.assertEqual(result['tool'], TOOL['name'])
