import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch

from projects import ProjectError, Projects, TOOL, read_file
from service import Service, Store, Responses


def request(action, *, project=None, topic=None, file=None):
    return dict(action=action, project=project, topic=topic, file=file)


class ProjectTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.state = self.root / 'state'
        self.state.mkdir(mode=0o700)
        self.repo = self.root / 'demo'
        self.repo.mkdir()
        (self.repo / 'source.txt').write_text('Original source.\n')
        subprocess.run(['git', 'init', '-q', self.repo], check=True)
        self.git('add', 'source.txt')
        self.git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'Start')
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        codex = self.bin / 'codex'
        codex.write_text("""#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys
import time
argv = sys.argv[1:]
os.chdir(argv[argv.index('-C') + 1])
assert '--ignore-user-config' in argv
assert any('trust_level="untrusted"' in arg for arg in argv)
assert any('":root"="deny"' in arg for arg in argv)
assert 'OPENAI_API_KEY' not in os.environ
prompt = sys.stdin.read()
if 'resume' not in argv:
    print(json.dumps({'type':'thread.started','thread_id':'fake-codex-session'}), flush=True)
else:
    assert 'fake-codex-session' in argv
if 'wait for stop' in prompt:
    time.sleep(10)
if 'wait for follow-up' in prompt:
    time.sleep(.55)
with Path('source.txt').open('a') as out:
    out.write(prompt.splitlines()[-1] + (' (resumed)' if 'resume' in argv else '') + '\\n')
print(json.dumps({'type':'item.completed','item':{'type':'command_execution','exit_code':0}}), flush=True)
""")
        codex.chmod(0o755)
        environment = patch.dict(os.environ, {'PATH': f'{self.bin}:{os.environ["PATH"]}',
                                              'OPENAI_API_KEY': 'fixture-never-forwarded'})
        environment.start()
        self.addCleanup(environment.stop)
        self.projects = Projects(self.state)
        self.projects.register('DesOS', str(self.repo))
        self.addCleanup(lambda: self.projects.close())

    def git(self, *args):
        subprocess.run(['git', '-C', self.repo, *args], check=True)

    def wait_state(self, identifier, *states):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            row = self.projects.get(identifier)
            if row['state'] in states:
                return row
            time.sleep(.02)
        self.fail(f'The fixture did not reach {states}: {dict(self.projects.get(identifier))}')

    def test_file_lookup_and_read_stay_in_the_registered_project(self):
        outside = self.root / 'outside.txt'
        outside.write_text('outside')
        (self.repo / 'jump.txt').symlink_to(outside)
        (self.repo / '.env').write_text('private')
        self.assertIn('source.txt', self.projects.dispatch(request('find', file='source'), 'Find source'))
        self.assertEqual(self.projects.dispatch(request('read', file='source.txt'), 'Read source'), 'Original source.\n')
        for path in ('../outside.txt', '.env', '/etc/passwd'):
            with self.assertRaises(ProjectError):
                read_file(self.repo, path)
        with self.assertRaises(OSError):
            read_file(self.repo, 'jump.txt')
        (self.repo / 'unicode.txt').write_text('x' * 2999 + 'é')
        self.assertTrue(read_file(self.repo, 'unicode.txt').endswith('[Excerpt truncated]'))

    def test_continues_by_context_after_restarting_the_companion(self):
        self.projects.dispatch(request('start', project='DesOS', topic='voice timeout'), 'check voice')
        job = self.projects.focus()['id']
        self.wait_state(job, 'finished')
        self.projects.close()
        self.projects = Projects(self.state)
        self.projects.dispatch(request('continue'), 'also check the tests')
        self.assertEqual(self.wait_state(job, 'finished')['session'], 'fake-codex-session')
        tree = self.projects.root / job / 'tree'
        self.assertIn('also check the tests (resumed)', (tree / 'source.txt').read_text())
        self.assertEqual((self.repo / 'source.txt').read_text(), 'Original source.\n')
        notices = self.projects.pending_notices()
        self.assertEqual(len(notices), 1)
        self.assertIn('Changed files in its worktree: 1', notices[0])
        self.assertEqual(self.projects.pending_notices(), [])
        with self.projects.db:
            self.projects.db.execute('UPDATE jobs SET session=NULL WHERE id=?', (job,))
        with self.assertRaisesRegex(ProjectError, 'did not save'):
            self.projects.dispatch(request('continue'), 'also check this')

    def test_multiple_independent_jobs_prompt_only_when_topic_is_ambiguous(self):
        self.projects.dispatch(request('start', project='DesOS', topic='voice timeout'), 'voice work')
        voice = self.projects.focus()['id']
        self.projects.dispatch(request('start', project='DesOS', topic='login timeout'), 'login work')
        login = self.projects.focus()['id']
        self.wait_state(voice, 'finished')
        self.wait_state(login, 'finished')
        self.assertNotEqual(voice, login)
        with self.assertRaisesRegex(ProjectError, 'voice timeout.*login timeout|login timeout.*voice timeout'):
            self.projects.dispatch(request('continue', topic='timeout'), 'also check the timeout')
        self.projects.dispatch(request('continue', topic='voice'), 'also check retries')
        self.assertEqual(self.projects.focus()['id'], voice)
        self.wait_state(voice, 'finished')
        self.assertNotIn('retries', (self.projects.root / login / 'tree' / 'source.txt').read_text())

    def test_follow_up_queues_on_running_job_and_stop_cancels_a_turn(self):
        self.projects.dispatch(request('start', project='DesOS', topic='sound'), 'wait for follow-up')
        job = self.projects.focus()['id']
        self.wait_state(job, 'running')
        self.assertIn('queued', self.projects.dispatch(request('continue'), 'also try headphones'))
        self.wait_state(job, 'finished')
        self.assertIn('also try headphones (resumed)',
                      (self.projects.root / job / 'tree' / 'source.txt').read_text())
        self.projects.dispatch(request('continue'), 'wait for stop')
        self.wait_state(job, 'running')
        self.projects.dispatch(request('cancel'), 'stop this job')
        self.wait_state(job, 'stopped')

    def test_chat_tool_waits_for_shell_authorization(self):
        class Provider:
            def request(self, key, model, instructions, context, **options):
                assert options['projects']
                return {'project': request('read', project='DesOS', file='source.txt')}
        emitted = []
        service = Service(Store(self.state), emitted.append, provider=Provider(), environment_key='fixture')
        try:
            service.command({'type': 'configure', 'enabled': True, 'desktop_enabled': True})
            service.command({'type': 'send', 'text': 'Read source.txt in DesOS', 'id': 41})
            deadline = time.monotonic() + 3
            while not any(event['type'] == 'project_request' for event in emitted):
                service.pump()
                self.assertLess(time.monotonic(), deadline)
                time.sleep(.01)
            pending = next(item for item in emitted if item['type'] == 'project_request')
            self.assertEqual(pending['client_id'], 41)
            self.assertFalse(any(item.get('text') == 'Original source.\n' for item in emitted))
            service.command({'type': 'project_authorized', 'task': pending['task'], 'allowed': True})
            self.assertEqual(service.store.messages()[-1]['text'], 'Original source.\n')
        finally:
            service.close()

    def test_voice_project_tool_uses_the_current_utterance_and_shell_permission(self):
        class Voice:
            def __init__(self, emit, transcript):
                self.transcript = transcript
                self.outputs = []
            def start(self, *args, **options):
                self.options = options
            def stop(self, reason):
                pass
            def desktop_result(self, call_id, summary, *, followup=False):
                self.outputs.append((call_id, summary))

        emitted = []
        service = Service(Store(self.state), emitted.append,
                          environment_key='fixture', voice_factory=Voice)
        try:
            service.command({'type':'configure','enabled':True,'desktop_enabled':True})
            service.command({'type':'voice_start','id':12})
            self.assertIn(TOOL, service.voice.options['tools'])
            service.voice.transcript('user', 'Find the source file')
            service.voice.options['desktop']({
                'name':TOOL['name'], 'call_id':'fixture-call',
                'arguments':json.dumps(request('find', project='DesOS', file='source')),
            })
            service.pump()
            event = next(item for item in emitted if item['type'] == 'project_request')
            self.assertEqual((event['source'], event['client_id']), ('voice', 12))
            self.assertFalse(service.voice.outputs)
            service.command({'type':'project_authorized','task':event['task'],'allowed':True})
            self.assertEqual(service.voice.outputs, [('fixture-call', 'Project matches:\nsource.txt')])
        finally:
            service.close()

    def test_responses_tools_only_offer_project_operations_when_enabled(self):
        self.assertNotIn('tools', Responses.body('test', 'test', []))
        body = Responses.body('test', 'test', [], desktop=True, projects=True)
        self.assertIn(TOOL, body['tools'])
        extracted = Responses.extract({'status':'completed','output':[{
            'type':'function_call', 'name':TOOL['name'], 'arguments':json.dumps(request('status'))
        }]})
        self.assertEqual(extracted, {'project':request('status')})
