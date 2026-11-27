import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import service
import workspace


class CapabilityStatusTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.voice = Mock()
        self.state = service.Service(service.Store(Path(temp.name)), lambda event: None,
                                     environment_key='fixture', voice_factory=lambda *args: self.voice)
        self.state.config.update(enabled=True, desktop_enabled=True, visual_enabled=False)
        self.addCleanup(self.state.close)

    def test_legacy_request_and_pagination_validate_the_offset(self):
        self.assertEqual(workspace.capability_arguments({'arguments':'{}'}), {'offset':0})
        self.assertEqual(workspace.capability_arguments({'arguments':'{"offset":2}'}), {'offset':2})
        for offset in (True, -1, 1.5, '3'):
            with self.assertRaises(workspace.RoutineError):
                workspace.capability_arguments({'arguments': json.dumps({'offset':offset})})
        catalog = {f'tool{i}':{'area':f'Area {i}', 'operations':[f'op{n}' for n in range(40)]}
                   for i in range(75)}
        catalog['large'] = {'area':'Large', 'operations':['a' * 32000]}
        seen, offset = [], 0
        while offset is not None:
            raw = workspace.capability_page(catalog, {'account':'user'}, offset, service.MAX_TOOL_SUMMARY)
            self.assertEqual(raw, service.tool_summary(raw))
            data = json.loads(raw)
            seen.extend(data['capabilities'])
            previous, offset = offset, data['next_offset']
            self.assertTrue(offset is None or offset > previous)
        self.assertEqual(seen, list(catalog))

    def test_program_inventory_uses_the_actual_executor_paths(self):
        def which(exe, *, path=None):
            if exe in ('pdftotext', 'wpctl', 'nmcli', 'powerprofilesctl'):
                return '/some/unrelated/path/' + exe
            if exe == '/fixed/tess' or exe == 'claude' and path is not None:
                return exe
            return None
        with patch.object(service.shutil, 'which', side_effect=which), \
             patch.object(service.document_text, 'PDFTOTEXT', '/fixed/pdf'), \
             patch.object(service.document_text, 'TESSERACT', '/fixed/tess'):
            result = json.loads(self.state.capabilities())['installed_programs']
        for binary in ('wpctl','nmcli','powerprofilesctl','pdftotext','codex'):
            self.assertFalse(result[binary], binary)
        self.assertTrue(result['tesseract'])
        self.assertTrue(result['claude'])

    def test_status_uses_tools_offered_when_voice_or_chat_started(self):
        registered = ['Fixture']
        self.state.projects.list_projects = lambda: list(registered)
        self.state.start_voice(client_id=3)
        advertised = {tool['name'] for tool in self.voice.start.call_args.kwargs['tools']}
        self.assertIn('project_work', advertised)
        registered.clear()
        self.state.begin_local({'offset':0}, 'What tools?', 3, 'voice', 'v',
                               tool=workspace.CAPABILITIES['name'])
        self.state.authorize_local(self.state.local_pending['task'], True)
        actual = json.loads(self.voice.desktop_result.call_args.args[1])['capabilities']
        self.assertEqual(set(actual), advertised)
        self.state.stop_voice('stopped')
        self.state.finish_voice()
        self.state.request_response = Mock()
        self.state.request('What tools?', client_id=7, journal=True)
        turn = self.state.request_response.call_args.args[0]
        registered.append('New project')
        self.state.begin_local({'offset':0}, 'What tools?', 7, 'text', 'c', turn=turn,
                               tool=workspace.CAPABILITIES['name'])
        self.state.authorize_local(self.state.local_pending['task'], True)
        self.assertNotIn('project_work', json.loads(turn['file_summary'])['capabilities'])
