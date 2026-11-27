import json
from pathlib import Path
import tempfile
import threading
import unittest

import system_actions as system
from system_actions import SystemActions, SystemActionError


class SystemTests(unittest.TestCase):
    def setUp(self):
        self.cancel = threading.Event()
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.calls = []
        self.audio_muted = False
        self.profile = 'balanced'
        self.zone = 'UTC'
        self.media_state = 'Paused'
        self.track = 1
        self.players = ['example']
        self.unit_active = 'inactive'
        self.invocation = 'old'
        self.fragment = '/usr/lib/systemd/system/example.service'
        self.actions = SystemActions(run=self.run_helper, sys=self.root / 'sys', proc=self.root / 'proc')

    def run_helper(self, args, cancel, timeout=5):
        self.calls.append(args)
        if args[0] == 'wpctl':
            if args[1] == 'set-mute':
                self.audio_muted = args[-1] == '1'
                return ''
            return 'Volume: 0.75' + (' [MUTED]' if self.audio_muted else '')
        if args[0] == 'powerprofilesctl':
            if args[1] == 'set':
                self.profile = args[-1]
            return self.profile
        if 'SetBrightness' in args:
            self.put('sys/class/backlight/panel/brightness', args[-1])
            return ''
        if args[0] == 'nmcli':
            return 'connected:full' if 'general' in args else 'lan0:ethernet:connected'
        if args[0] == 'timedatectl':
            return f'Timezone={self.zone}\nNTP=yes\nNTPSynchronized=yes\n'
        if 'SetTimezone' in args:
            self.zone = args[-2]
            return ''
        if 'list-unit-files' in args:
            return 'dormant.service disabled disabled\nexample.service enabled enabled'
        if 'list-units' in args:
            return 'example.service loaded active running Example Service\nfailed.service loaded failed failed Another Service'
        if 'show' in args:
            return (f'Id=example.service\nLoadState=loaded\nActiveState={self.unit_active}\n'
                    f'SubState={"running" if self.unit_active == "active" else "dead"}\n'
                    f'FragmentPath={self.fragment}\nJob=\nInvocationID={self.invocation}')
        for verb in ('start', 'stop', 'restart'):
            if verb in args or verb.title() + 'Unit' in args:
                self.unit_active = 'inactive' if verb == 'stop' else 'active'
                self.invocation += '1'
                return ''
        if 'ListNames' in args:
            return json.dumps({'type': 'as', 'data': [[system.PLAYER_PREFIX + p for p in self.players]]})
        if 'get-property' in args:
            values = {'PlaybackStatus': self.media_state, 'CanGoNext': True, 'CanGoPrevious': True,
                      'Metadata': {'mpris:trackid': {'data': str(self.track)}}}
            return json.dumps({'data': values[args[-1]]})
        if args[-1] in ('Play', 'Pause', 'Next', 'Previous'):
            if args[-1] in ('Next', 'Previous'):
                self.track += 1 if args[-1] == 'Next' else -1
            else:
                self.media_state = 'Playing' if args[-1] == 'Play' else 'Paused'
            return ''
        self.fail(f'Unexpected command {args}')

    def put(self, path, content):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)

    def ask(self, action, target=None, value=None, request_id='turn-1'):
        req = system.call_arguments({'arguments': json.dumps(dict(action=action, target=target, value=value))})
        return self.actions.dispatch(req, self.cancel, request_id=request_id)

    def test_validation_and_cancellation_precede_actions(self):
        for action, target, value in [('set_output_mute', None, True), ('set_brightness', None, 101),
                                      ('start_user_service', '-evil.service', None),
                                      ('restart_system_service', 'arbitrary/name.service', None),
                                      ('stop_system_service', '*.service', None),
                                      ('set_timezone', '../etc/shadow', None), ('set_timezone', 'Does/NotExist', None),
                                      ('resources', 'irrelevant', None), ('clock', None, 1),
                                      ('play', 'one;program', None), ('unknown', None, None)]:
            with self.subTest(action=action, target=target), self.assertRaises(SystemActionError):
                self.ask(action, target, value)
        self.cancel.set()
        with self.assertRaisesRegex(SystemActionError, 'cancelled'):
            self.ask('set_output_mute', value=1)
        self.assertEqual(self.calls, [])

    def test_machine_resources_and_network(self):
        self.put('proc/meminfo', 'MemTotal: 8192 kB\nMemAvailable: 4096 kB\nSwapTotal: 2048 kB\nSwapFree: 1024 kB\n')
        self.put('proc/uptime', '1800.0 3.0')
        self.put('proc/loadavg', '.02 .03 .01 1/500 12345')
        summary = self.ask('resources')
        for phrase in ('30 minutes', '4 MiB available of 8 MiB', '.02, .03, .01', '1 MiB free of 2', 'GiB free'):
            self.assertIn(phrase, summary)
        self.assertIn('lan0:ethernet:connected', self.ask('network'))
        self.assertNotIn('--show-secrets', sum(self.calls, []))

    def test_brightness_verified_with_hardware_resolution_and_ambiguous_outputs(self):
        self.put('sys/class/backlight/panel/brightness', '1')
        self.put('sys/class/backlight/panel/max_brightness', '4')
        self.assertIn('25%', self.ask('brightness'))
        self.assertIn('50%', self.ask('set_brightness', value=45))
        self.assertEqual(self.calls[-1][-2:], ['panel', '2'])
        self.put('sys/class/backlight/other/brightness', '1')
        with self.assertRaisesRegex(SystemActionError, 'More than one'):
            self.ask('set_brightness', value=75)
        self.assertEqual(len(self.calls), 1)

    def test_system_battery_and_unavailable_profile(self):
        self.put('sys/class/power_supply/BAT0/type', 'Battery')
        self.put('sys/class/power_supply/BAT0/status', 'Discharging')
        self.put('sys/class/power_supply/BAT0/capacity', '62')
        self.put('sys/class/power_supply/accessory/type', 'Battery')
        self.put('sys/class/power_supply/accessory/scope', 'Device')
        self.assertEqual(self.ask('set_power_profile', 'power-saver'), 'Power profile: power-saver\nBAT0: 62%, Discharging.')
        def missing(*args):
            raise SystemActionError('Missing helper.')
        self.actions.run = missing
        self.assertIn('BAT0: 62%', self.ask('power'))
        with self.assertRaisesRegex(SystemActionError, 'Missing'):
            self.ask('set_power_profile', 'balanced')

    def test_audio_set_and_check_actual_state(self):
        self.assertIn('75%, unmuted', self.ask('audio'))
        self.assertIn('75%, muted', self.ask('set_output_mute', value=1))
        self.actions.run = lambda args, cancel: 'Volume: 0.50 [MUTED]'
        with self.assertRaisesRegex(SystemActionError, 'unconfirmed'):
            self.ask('set_output_mute', value=0)

    def test_services_scope_filter_and_read_after_change(self):
        self.assertIn('example.service: active/running', self.ask('system_services', 'exam'))
        self.assertNotIn('failed.service', self.ask('user_services', 'exam'))
        self.assertIn('dormant.service: unit file disabled', self.ask('user_services', 'dormant'))
        self.assertIn('active/running', self.ask('start_user_service', 'example.service'))
        self.assertIn('inactive/dead', self.ask('stop_user_service', 'example.service'))
        self.assertTrue(all('--user' in args for args in self.calls if 'stop' in args or 'start' in args))
        self.assertIn('active/running', self.ask('restart_system_service', 'example.service'))
        ops = [c for c in self.calls if 'RestartUnit' in c]
        self.assertEqual(len(ops), 1)
        self.assertIn('--allow-interactive-authorization=yes', ops[0])
        self.assertIn('active/running', self.ask('restart_system_service', 'example.service'))
        self.assertEqual([c for c in self.calls if 'RestartUnit' in c], ops)
        self.fragment = '/run/systemd/transient/example.service'
        with self.assertRaisesRegex(SystemActionError, 'persistent unit file'):
            self.ask('stop_system_service', 'example.service')
        self.assertFalse(any('StopUnit' in c for c in self.calls))

    def test_native_authorization_owns_pending_decision_across_chat_close(self):
        entered, approve = threading.Event(), threading.Event()
        def auth(args, cancel, timeout=5):
            if 'SetTimezone' in args:
                entered.set()
                if not approve.wait(2):
                    raise SystemActionError('Authorization expired.')
                self.assertFalse(cancel.is_set())
            return self.run_helper(args, cancel, timeout)
        self.actions.run = auth
        self.assertIn('Pending native', self.ask('set_timezone', 'Europe/London'))
        self.assertTrue(entered.is_set())
        self.cancel.set()
        self.cancel = threading.Event()
        self.assertIn('Pending native', self.ask('set_timezone', 'Europe/London'))
        with self.assertRaisesRegex(SystemActionError, 'pending'):
            self.ask('start_system_service', 'example.service')
        approve.set()
        self.assertTrue(next(iter(self.actions.native.values()))['done'].wait(2))
        self.assertIn('Time zone: Europe/London', self.ask('admin_status'))
        self.assertIn('Time zone: Europe/London', self.ask('clock'))
        self.assertEqual(1, sum('SetTimezone' in c for c in self.calls))

    def test_media_selection_and_track_retry(self):
        self.players.append('second')
        self.assertIn('example: Paused', self.ask('media_players'))
        with self.assertRaisesRegex(SystemActionError, 'Choose which'):
            self.ask('play')
        self.assertIn('Playing', self.ask('play', 'example'))
        self.assertIn('Paused', self.ask('pause', 'example'))
        self.assertIn('track changed', self.ask('next_track', 'example'))
        self.assertIn('track changed', self.ask('next_track', 'example'))
        self.assertEqual(self.track, 2)
        self.assertIn('track changed', self.ask('previous_track', 'example', request_id='another-turn'))
        self.assertEqual(self.track, 1)
        self.players.clear()
        with self.assertRaisesRegex(SystemActionError, 'unavailable'):
            self.ask('pause')

    def test_package_inventory_policy_and_updates_use_local_cache(self):
        def packages(args, cancel, timeout=5):
            self.calls.append(args)
            if args[0] == 'dpkg-query':
                return '\n'.join(f'hi \tfixture-{i}\t1.0' for i in range(17)) + '\nrc \tremoved\t3.0'
            if args[0] == 'apt-cache':
                return 'fixture:\n  Installed: 1.0\n  Candidate: 1.5\n  Version table:\n     1.5 500'
            return 'Listing...\nfixture/main 1.5 amd64 [upgradable from: 1.0]'
        self.actions.run = packages
        first = self.ask('installed_packages')
        self.assertIn('17 installed packages matched', first)
        self.assertIn('[Next offset: 15]', first)
        self.assertNotIn('removed', first)
        self.assertIn('fixture-15', self.ask('installed_packages', value=15))
        self.assertIn('candidate: 1.5', self.ask('package_policy', 'fixture'))
        self.assertIn('1.0 → 1.5', self.ask('package_updates', 'fixt'))
        with self.assertRaises(SystemActionError):
            self.ask('package_policy', '-o')
        self.assertTrue(all('update' not in args and 'install' not in args for args in self.calls))

    def test_saved_profile_disambiguation_and_verified_activation(self):
        uuid1 = '12345678-1234-1234-1234-123456789abc'
        uuid2 = 'abcdef12-1234-1234-1234-123456789abc'
        activated = []
        matches = [uuid1, uuid2]
        def nm(args, cancel, timeout=5):
            self.calls.append(args)
            if args[-1] == 'radio':
                return 'enabled:enabled'
            if args[-1] == 'show':
                return '\n'.join(f'802-11-wireless:{u}:{"yes:activated" if u in activated else "no:"}:Desk\\:work' for u in matches)
            if 'up' in args:
                self.assertEqual(args[-2:], ['uuid', uuid2])
                activated.append(args[-1])
                return ''
            self.fail(f'Unexpected network command {args}')
        self.actions.run = nm
        inventory = self.ask('wifi_profiles')
        self.assertIn('Desk:work', inventory)
        with self.assertRaisesRegex(SystemActionError, 'Several saved Wi-Fi profiles'):
            self.ask('connect_wifi', 'Desk:work')
        self.assertFalse(any('up' in c for c in self.calls))
        self.assertIn('is active', self.ask('connect_wifi', uuid2))
        self.assertIn('is active', self.ask('connect_wifi', uuid2))
        self.assertEqual(activated, [uuid2])
        self.assertTrue(all('password' not in c and '--show-secrets' not in c and 'rescan' not in c for c in self.calls))

    def test_wifi_change_handles_lost_call_and_failed_readback(self):
        entered, respond = threading.Event(), threading.Event()
        radio = ['enabled', 'enabled']
        active_changes = []
        def nm(args, cancel, timeout=5):
            if args[-1] == 'radio':
                return ':'.join(radio)
            if args[-1] == 'off':
                active_changes.append(args[-1])
                entered.set()
                if not respond.wait(2):
                    raise SystemActionError('NetworkManager unavailable.')
                self.assertFalse(cancel.is_set())
                radio[-1] = 'disabled'
                return ''
            if args[-1] == 'on':
                return ''  # Driver refused the new setting.
            self.fail(f'Unexpected network command {args}')
        self.actions.run = nm
        self.assertIn('Pending', self.ask('set_wifi_radio', value=0))
        self.assertTrue(entered.is_set())
        self.cancel.set()  # The voice session loses its network after submission.
        self.cancel = threading.Event()
        self.assertIn('Pending', self.ask('set_wifi_radio', value=0))
        respond.set()
        self.assertTrue(next(iter(self.actions.native.values()))['done'].wait(2))
        self.assertIn('radio is disabled', self.ask('admin_status'))
        self.assertEqual(active_changes, ['off'])
        with self.assertRaisesRegex(SystemActionError, 'unconfirmed'):
            self.ask('set_wifi_radio', value=1, request_id='turn-2')

    def test_connect_wifi_verifies_uuid_state_after_manager_returns(self):
        uuid = '00000000-1111-2222-3333-444444444444'
        def nm(args, cancel, timeout=5):
            if args[-1] == 'radio':
                return 'enabled:enabled'
            if args[-1] == 'show':
                return f'802-11-wireless:{uuid}:no::Fixture'
            return ''
        self.actions.run = nm
        with self.assertRaisesRegex(SystemActionError, 'Connection is unconfirmed'):
            self.ask('connect_wifi', 'Fixture')
        with self.assertRaisesRegex(SystemActionError, 'not found'):
            self.ask('connect_wifi', 'Other')

    def test_display_and_audio_device_inventory_omit_streams(self):
        self.put('sys/class/drm/card0-eDP-1/status', 'connected')
        self.put('sys/class/drm/card0-eDP-1/enabled', 'enabled')
        self.assertIn('card0-eDP-1: connected, enabled', self.ask('display_outputs'))
        self.actions.run = lambda args, cancel: ('Audio\n ├─ Sinks:\n │  *   28. Speaker [vol: 1.00]\n'
                                                  ' ├─ Sources:\n │      29. Microphone\n └─ Streams:\n'
                                                  '    32. Private app\nVideo\n ├─ Sources:\n  40. Camera')
        self.assertEqual(self.ask('audio_devices'), 'Output (default): Speaker\nInput: Microphone')

    def test_cancelling_a_service_preflight_prevents_native_submission(self):
        def cancel_during_preflight(args, cancel, timeout=5):
            if 'show' in args:
                self.cancel.set()
            return self.run_helper(args, cancel, timeout)
        self.actions.run = cancel_during_preflight
        with self.assertRaisesRegex(SystemActionError, 'cancelled'):
            self.ask('start_system_service', 'example.service')
        self.assertFalse(any('StartUnit' in c for c in self.calls))

    def test_native_error_retained_without_success_claim(self):
        def denied(*args, **kwargs):
            raise SystemActionError('Authorization declined.')
        self.actions.run = denied
        with self.assertRaisesRegex(SystemActionError, 'Authorization declined'):
            self.ask('set_timezone', 'Europe/London')
        self.assertIn('Authorization declined', self.ask('admin_status'))


if __name__ == '__main__':
    unittest.main()
