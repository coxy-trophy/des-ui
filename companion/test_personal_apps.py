import concurrent.futures
import json
import os
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, unquote, urlsplit

from personal_apps import FIELDS, PersonalAppError, PersonalApps, call_arguments


def action(kind, **fields):
    return call_arguments({'arguments': json.dumps({**dict.fromkeys(FIELDS), 'action': kind, **fields})})


class PersonalAppTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.apps = PersonalApps(self.root)
        self.cancel = threading.Event()
        config = patch.dict(os.environ, {'XDG_CONFIG_HOME': str(self.root / 'config'),
                                          'PATH': str(self.root)})
        config.start()
        self.addCleanup(config.stop)

    def handler(self, name, status=0):
        program = self.root / name
        program.write_text('#!/usr/bin/python3\nimport json,os,sys\nfrom pathlib import Path\n'
                           'assert "OPENAI_API_KEY" not in os.environ and "ANTHROPIC_API_KEY" not in os.environ\n'
                           f'with Path({str(self.root / "calls")!r}).open("a") as f: '
                           'print(json.dumps(sys.argv[1:]), file=f)\n' f'sys.exit({status})\n')
        program.chmod(0o700)

    def test_mail_draft_is_literal_and_one_launch_per_request_after_restart(self):
        self.handler('gio')
        draft = action('draft_email', recipients=['someone+tag@example.org'],
                       title='Re: work & elsewhere?', body='Hi café\nBcc: fiction@example.org\n$HOME')
        with patch.dict(os.environ, {'OPENAI_API_KEY': 'fixture', 'ANTHROPIC_API_KEY': 'fixture'}):
            first = self.apps.dispatch(draft, 'turn-a', self.cancel)
        self.assertIn('accepted', first)
        self.assertEqual(PersonalApps(self.root).dispatch(draft, 'turn-a', self.cancel), first)
        calls = (self.root / 'calls').read_text().splitlines()
        self.assertEqual(len(calls), 1)
        verb, uri = json.loads(calls[0])
        self.assertEqual(verb, 'open')
        parsed = urlsplit(uri)
        self.assertEqual(parsed.scheme, 'mailto')
        self.assertEqual(unquote(parsed.path), 'someone+tag@example.org')
        self.assertEqual(parse_qs(parsed.query), {'subject': ['Re: work & elsewhere?'],
                                                  'body': ['Hi café\r\nBcc: fiction@example.org\r\n$HOME']})

    def test_clock_calendar_keeps_events_across_retries_and_concurrent_adds(self):
        text = 'Résumé, ' * 13
        event = action('add_event', title=text, start='2026-11-26T10:00+02:30', end='2026-11-26T11:00+02:30',
                       location='Office; room two', body='First\nBEGIN:VALARM')
        all_day = action('add_event', title='Days off', start='2026-12-01', end='2026-12-03')
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            requests = [(event, 'a'), (all_day, 'b')]
            futures = [pool.submit(self.apps.dispatch, item, turn, self.cancel) for item, turn in requests]
            self.assertTrue(all('Saved' in future.result() for future in futures))
        self.apps.dispatch(event, 'a', self.cancel)
        files = list((self.root / 'config/des-ui/calendars').glob('*.ics'))
        self.assertEqual(len(files), 1)
        self.assertEqual(files[0].stat().st_mode & 0o777, 0o600)
        raw = files[0].read_bytes()
        self.assertTrue(all(len(line) <= 75 for line in raw.split(b'\r\n')))
        decoded = raw.decode().replace('\r\n ', '')
        self.assertEqual(decoded.count('BEGIN:VEVENT\r\n'), 2)
        self.assertIn('SUMMARY:' + text.replace(',', r'\,'), decoded)
        self.assertIn('DESCRIPTION:First\\nBEGIN:VALARM\r\n', decoded)
        self.assertIn('DTSTART:20261126T073000Z\r\n', decoded)
        self.assertIn('DTEND;VALUE=DATE:20261203\r\n', decoded)
        self.assertIn('LOCATION:Office\\; room two', decoded)

    def test_calendar_draft_preserved_if_handler_fails_and_cancel_preserves_desktop(self):
        self.handler('xdg-open', 4)
        item = action('calendar_draft', title='Design review', start='2026-12-05T08:30')
        reply = self.apps.dispatch(item, 'a', self.cancel)
        self.assertIn('could not open', reply)
        argv = json.loads((self.root / 'calls').read_text())
        self.assertEqual(len(argv), 1)
        self.assertIn('DTSTART:20261205T083000', Path(argv[0]).read_text())
        self.assertIn(argv[0], reply)
        self.assertFalse((self.root / 'config').exists())
        self.cancel.set()
        with self.assertRaisesRegex(PersonalAppError, 'no longer active'):
            self.apps.dispatch(item, 'b', self.cancel)
        self.assertEqual(len(list(self.apps.root.glob('*.ics'))), 1)

    def test_invalid_recipients_headers_dates_and_conflicting_calendar_are_rejected(self):
        for fields in (
            dict(recipients=['a@example.org\r\nBcc: x@example.org']),
            dict(recipients=['Someone <a@example.org>']),
            dict(title='subject\nBcc: x@example.org'),
        ):
            with self.subTest(fields=fields), self.assertRaises(PersonalAppError):
                action('draft_email', **fields)
        for start, end in [('2026-02-30', None), ('2026-12-01', '2026-12-01'),
                           ('2026-12-01T16:00Z', '2026-12-01T16:30')]:
            with self.subTest(start=start, end=end), self.assertRaises(PersonalAppError):
                action('add_event', title='Fixture', start=start, end=end)
        location = self.root / 'config/des-ui/calendars/des-companion.ics'
        location.parent.mkdir(parents=True)
        location.write_text('Existing content')
        with self.assertRaisesRegex(PersonalAppError, 'cannot be extended safely'):
            self.apps.dispatch(action('add_event', title='Fixture', start='2026-12-01'), 'a', self.cancel)
        self.assertEqual(location.read_text(), 'Existing content')
