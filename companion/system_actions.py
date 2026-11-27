"""Read local machine state and operate named controls through the desktop's Linux services."""
from collections import OrderedDict
import json
import os
from pathlib import Path
import platform
import re
import selectors
import shutil
import subprocess
import threading
import time
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

READ_ONLY = ('resources', 'power', 'brightness', 'audio', 'network', 'clock', 'wifi_radio', 'audio_devices', 'display_outputs')
LISTINGS = ('installed_packages', 'package_updates', 'wifi_profiles')
WIFI_CHANGES = ('set_wifi_radio', 'connect_wifi')
PACKAGE = re.compile(r'[a-z0-9][a-z0-9.+-]*(?::[a-z0-9][a-z0-9-]*)?')
PROFILE_UUID = re.compile(r'[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}', re.I)
SERVICE_QUERIES = ('user_services', 'system_services')
SERVICE_CHANGES = ('start_user_service', 'stop_user_service', 'restart_user_service',
                   'start_system_service', 'stop_system_service', 'restart_system_service')
MEDIA = ('media_players', 'play', 'pause', 'next_track', 'previous_track')
PROFILES = ('power-saver', 'balanced', 'performance')
ACTIONS = (*READ_ONLY, *LISTINGS, *WIFI_CHANGES, 'package_policy', *SERVICE_QUERIES, *SERVICE_CHANGES, *MEDIA, 'set_brightness',
           'set_output_mute', 'set_power_profile', 'set_timezone', 'admin_status')
PLAYER_PREFIX = 'org.mpris.MediaPlayer2.'
PLAYER_INTERFACE = 'org.mpris.MediaPlayer2.Player'
PLAYER_PATH = '/org/mpris/MediaPlayer2'

TOOL = {
    'type': 'function', 'name': 'system_controls', 'strict': True,
    'description': 'Inspect live Linux resource usage, power, network state and saved Wi-Fi profiles, package versions and updates, output devices, audio, brightness, media players, clock or services. Change a named desktop control and read back its state.',
    'parameters': {
        'type': 'object', 'additionalProperties': False, 'required': ['action', 'target', 'value'],
        'properties': {
            'action': {'type': 'string', 'enum': list(ACTIONS)},
            'target': {'type': ['string', 'null'], 'description': 'Optional service name filter for listing, exact installed .service name to start/stop/restart, player ID from media_players for playback, power-saver/balanced/performance for set_power_profile, IANA zone for set_timezone, optional filter for package or saved Wi-Fi lists, exact package for package_policy, or a saved name/UUID for connect_wifi. Otherwise null.'},
            'value': {'type': ['integer', 'null'], 'description': 'Brightness from 1 to 100, 1/0 for output mute or Wi-Fi radio on/off, or a continuation offset for a package/profile list. Otherwise null.'},
        },
    },
}
INSTRUCTIONS = (
    'Use system_controls for a current user request about this machine. Choose the relevant observation '
    'before assuming state. Only change a setting or service when the current user requests it. '
    'Use an exact service name from user_services or system_services and preserve its scope. '
    'Use media_players to select the intended player when several are open. Report the state actually '
    'returned. For system services and time zone changes, the operating system can ask for authorization. Check admin_status after a handoff, and wait for a confirmed result before taking dependent steps. The user '
    'handles authentication privately. Wi-Fi changes can disconnect voice. After reconnecting, check admin_status or inspect Wi-Fi state before retrying. Use only saved Wi-Fi profiles on the local machine. Package information uses the local APT cache. Check state before retrying an uncertain operation.'
)


class SystemActionError(ValueError):
    """A public system-control diagnostic."""


def _validate(args):
    if not isinstance(args, dict) or set(args) != {'action', 'target', 'value'}:
        raise SystemActionError('Invalid system control arguments.')
    action, target, value = args['action'], args['target'], args['value']
    if target is not None and (not isinstance(target, str) or not target.isprintable() or len(target) > 180):
        raise SystemActionError('Invalid system control target.')
    if value is not None and type(value) is not int:
        raise SystemActionError('Expected a whole number for this control.')
    if action in READ_ONLY or action in ('media_players', 'admin_status'):
        valid = target is None and value is None
    elif action == 'set_brightness':
        valid = target is None and value is not None and 1 <= value <= 100
    elif action in ('set_output_mute', 'set_wifi_radio'):
        valid = target is None and value in (0, 1)
    elif action in LISTINGS:
        valid = (target is None or bool(target.strip())) and (value is None or 0 <= value <= 1_000_000)
    elif action == 'package_policy':
        valid = value is None and PACKAGE.fullmatch(target or '')
    elif action == 'connect_wifi':
        valid = value is None and target is not None and bool(target.strip())
    elif action in SERVICE_QUERIES:
        valid = value is None and (target is None or bool(target.strip()))
    elif action in SERVICE_CHANGES:
        valid = value is None and re.fullmatch(r'[a-zA-Z0-9_][a-zA-Z0-9_@.:-]*\.service', target or '')
    elif action in MEDIA:
        valid = value is None and (target is None or re.fullmatch(r'[a-zA-Z0-9_-]+(?:\.[a-zA-Z0-9_-]+)*', target))
    elif action == 'set_power_profile':
        valid = target in PROFILES and value is None
    elif action == 'set_timezone':
        valid = value is None and re.fullmatch(r'[A-Za-z][A-Za-z0-9_+-]*(?:/[A-Za-z0-9_+-]+)*', target or '')
        if valid:
            try:
                ZoneInfo(target)
            except (ZoneInfoNotFoundError, ValueError):
                valid = False
    else:
        valid = False
    if not valid:
        raise SystemActionError('The system action or its arguments are invalid.')
    return args


def call_arguments(call):
    raw = call.get('arguments')
    if not isinstance(raw, str) or len(raw) > 2048:
        raise SystemActionError('Invalid system control request.')
    return _validate(json.loads(raw))


def _active(cancel):
    if cancel.is_set():
        raise SystemActionError('The system request was cancelled.')


def _run(argv, cancel, timeout=5):
    """Never wait for terminal input. Bound the helper's output, lifetime and cancellation."""
    _active(cancel)
    binary = '/usr/bin/' + argv[0]
    env = {key: os.environ[key] for key in ('HOME', 'DBUS_SESSION_BUS_ADDRESS', 'DBUS_SYSTEM_BUS_ADDRESS', 'XDG_RUNTIME_DIR')
           if key in os.environ}
    env.update(LC_ALL='C', PATH='/usr/bin:/bin', SYSTEMD_COLORS='0')
    try:
        child = subprocess.Popen([binary, *argv[1:]], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.DEVNULL, env=env)
    except OSError:
        raise SystemActionError(f'{argv[0]} is unavailable on this desktop.') from None
    deadline = time.monotonic() + timeout
    output = bytearray()
    limit = 2 * 1024 * 1024 if argv[0] in ('dpkg-query', 'apt') else 262144
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(child.stdout, selectors.EVENT_READ)
            while selector.get_map() or child.poll() is None:
                _active(cancel)
                if time.monotonic() >= deadline:
                    raise SystemActionError('The system service timed out. Check its current state before retrying.')
                if selector.select(.05):
                    chunk = os.read(child.stdout.fileno(), 8192)
                    if not chunk:
                        selector.unregister(child.stdout)
                    output.extend(chunk)
                    if len(output) > limit:
                        raise SystemActionError('The system service returned too much data.')
        if child.returncode != 0:
            raise SystemActionError(f'{argv[0]} could not complete this request in the current session.')
        return output.decode('utf-8', errors='replace').strip()
    finally:
        if child.poll() is None:
            child.kill()
        child.wait()
        child.stdout.close()


def _properties(text):
    return dict(line.split('=', 1) for line in text.splitlines() if '=' in line)


def _page(records, query, offset, label):
    matches = [record for record in records if not query or query.casefold() in record.casefold()]
    start = offset or 0
    if start > len(matches):
        raise SystemActionError('That offset is past the end of the current list.')
    result = [f'{len(matches)} {label} matched.']
    used = 0
    for row in matches[start:start + 15]:
        row = row[:360]
        if used + len(row) > 3100:
            break
        result.append(row)
        used += len(row) + 1
    next_offset = start + len(result) - 1
    if next_offset < len(matches):
        result.append(f'[Next offset: {next_offset}]')
    return '\n'.join(result)


class SystemActions:
    def __init__(self, *, run=_run, sys=Path('/sys'), proc=Path('/proc')):
        self.run = run
        self.sys = sys
        self.proc = proc
        self.lock = threading.Lock()
        self.native = OrderedDict()
        self.track_changes = OrderedDict()

    def dispatch(self, args, cancel, *, request_id=None):
        _validate(args)
        _active(cancel)
        action, target, value = args['action'], args['target'], args['value']
        if action == 'resources':
            return self.resources()
        if action in ('installed_packages', 'package_policy', 'package_updates'):
            return self.packages(action, target, value, cancel)
        if action == 'wifi_radio':
            hardware, software = self.radio(cancel)
            return f'Wi-Fi radio is {software}; hardware is {hardware}.'
        if action == 'wifi_profiles':
            records = [f'{name}: {state} ({uuid})' for uuid, name, state in self.profiles(cancel)]
            return _page(records, target, value, 'saved Wi-Fi profiles')
        if action in WIFI_CHANGES:
            return self.handoff(action, target, request_id, cancel, value=value)
        if action == 'audio_devices':
            return self.audio_devices(cancel)
        if action == 'display_outputs':
            return self.display_outputs()
        if action in ('brightness', 'set_brightness'):
            return self.brightness(value, cancel)
        if action in ('power', 'set_power_profile'):
            return self.power(target, cancel)
        if action in ('audio', 'set_output_mute'):
            return self.audio(value, cancel)
        if action == 'network':
            general = self.run(['nmcli', '-t', '-f', 'STATE,CONNECTIVITY', 'general', 'status'], cancel)
            devices = self.run(['nmcli', '-t', '-f', 'DEVICE,TYPE,STATE', 'device', 'status'], cancel)
            return f'Network state and connectivity: {general}.\nInterfaces (device:type:state):\n' + '\n'.join(devices.splitlines()[:20])[:2200]
        if action in SERVICE_QUERIES:
            return self.services(action == 'user_services', target, cancel)
        if action == 'admin_status':
            with self.lock:
                records = list(self.native.values())[-8:]
                return '\n'.join(row['result'] for row in reversed(records)) or 'No administrative requests in this Companion session.'
        if action == 'set_timezone' or action.endswith('_system_service'):
            return self.handoff(action, target, request_id, cancel)
        if action in SERVICE_CHANGES:
            return self.change_service(action, target, cancel)
        if action in MEDIA:
            return self.media(action, target, cancel, request_id)
        return self.clock(None, cancel)

    def resources(self):
        memory = {k: int(v) for k, v in re.findall(r'^(MemTotal|MemAvailable|SwapTotal|SwapFree):\s+(\d+) kB',
                                                    (self.proc / 'meminfo').read_text(), re.M)}
        def mib(key):
            return memory[key] // 1024
        if not all(key in memory for key in ('MemAvailable', 'MemTotal', 'SwapTotal', 'SwapFree')):
            raise SystemActionError('Linux memory statistics are unavailable.')
        uptime = float((self.proc / 'uptime').read_text().split()[0])
        load = (self.proc / 'loadavg').read_text().split()[:3]
        lines = [f'Linux {platform.release()}, {os.cpu_count()} logical CPUs; up {int(uptime // 60)} minutes.',
                 'Load averages (1/5/15 minutes): ' + ', '.join(load),
                 f'Memory: {mib("MemAvailable")} MiB available of {mib("MemTotal")} MiB. '
                 f'Swap: {mib("SwapFree")} MiB free of {mib("SwapTotal")} MiB.']
        for label, path in (('System filesystem', '/'), ('Home filesystem', Path.home())):
            disk = shutil.disk_usage(path)
            lines.append(f'{label}: {disk.free / 2**30:.1f} GiB free of {disk.total / 2**30:.1f} GiB.')
        return '\n'.join(lines)

    def brightness(self, value, cancel):
        devices = sorted((self.sys / 'class/backlight').glob('*'))
        if not devices:
            raise SystemActionError('No adjustable display backlight is present.')
        if value is not None and len(devices) > 1:
            raise SystemActionError('More than one display backlight is present. Choose the display in Settings.')
        readings = []
        for device in devices[:12]:
            maximum = int((device / 'max_brightness').read_text())
            if maximum <= 0:
                raise SystemActionError('The display backlight has no usable range.')
            if value is not None:
                level = max(1, round(value * maximum / 100))
                self.run(['busctl', '--system', 'call', 'org.freedesktop.login1',
                          '/org/freedesktop/login1/session/auto', 'org.freedesktop.login1.Session',
                          'SetBrightness', 'ssu', 'backlight', device.name, str(level)], cancel)
            current = int((device / 'brightness').read_text())
            percent = round(current * 100 / maximum)
            if value is not None and current != level:
                raise SystemActionError(f'The backlight currently reads {percent}%. The requested change is unconfirmed.')
            readings.append(f'{device.name}: {percent}% brightness.')
        return '\n'.join(readings)

    def power(self, requested, cancel):
        if requested:
            self.run(['powerprofilesctl', 'set', requested], cancel)
        lines = []
        try:
            profile = self.run(['powerprofilesctl', 'get'], cancel)
        except SystemActionError:
            _active(cancel)
            if requested:
                raise
            profile = 'unavailable'
        if requested and profile != requested:
            raise SystemActionError(f'The current power profile is {profile}. The requested change is unconfirmed.')
        lines.append('Power profile: ' + profile)
        for device in sorted((self.sys / 'class/power_supply').glob('*'))[:24]:
            try:
                if (device / 'type').read_text().strip() != 'Battery':
                    continue
                scope = device / 'scope'
                if scope.exists() and scope.read_text().strip() == 'Device':
                    continue
                state = (device / 'status').read_text().strip()
                percent = int((device / 'capacity').read_text())
                lines.append(f'{device.name}: {percent}%, {state}.')
            except (FileNotFoundError, ValueError):
                continue
        if len(lines) == 1:
            lines.append('No system battery level was reported.')
        return '\n'.join(lines)

    def audio(self, muted, cancel):
        sink = '@DEFAULT_AUDIO_SINK@'
        if muted is not None:
            self.run(['wpctl', 'set-mute', sink, str(muted)], cancel)
        output = self.run(['wpctl', 'get-volume', sink], cancel)
        match = re.fullmatch(r'Volume:\s+(\d+(?:\.\d+)?)\s*(\[MUTED\])?', output)
        if not match:
            raise SystemActionError('The desktop audio service returned no recognizable volume.')
        actual = bool(match[2])
        summary = f'Output volume: {float(match[1]):.0%}, {"muted" if actual else "unmuted"}.'
        if muted is not None and bool(muted) != actual:
            raise SystemActionError(summary + ' The requested change is unconfirmed.')
        return summary

    def packages(self, action, target, offset, cancel):
        if action == 'package_policy':
            text = self.run(['apt-cache', 'policy', '--', target], cancel, timeout=15)
            values = {}
            for line in text.splitlines():
                field, sep, version = line.strip().partition(': ')
                if sep and field in ('Installed', 'Candidate'):
                    values[field] = version[:180]
            if not values:
                return f'{target} is absent from the local package cache.'
            return f'{target} — installed: {values.get("Installed", "(none)")}; local APT candidate: {values.get("Candidate", "(none)")}.'
        if action == 'installed_packages':
            text = self.run(['dpkg-query', '-W', '-f=${db:Status-Abbrev}\t${binary:Package}\t${Version}\n'], cancel)
            rows = []
            for line in text.splitlines():
                fields = line.split('\t')
                # A held package is installed too; the second status letter is its actual state.
                if len(fields) == 3 and len(fields[0]) >= 2 and fields[0][1] == 'i':
                    rows.append(f'{fields[1]} {fields[2]}'[:180])
            return _page(rows, target, offset, 'installed packages')
        text = self.run(['apt', '-o', 'APT::Color=0', 'list', '--upgradable'], cancel, timeout=20)
        rows = []
        for line in text.splitlines():
            match = re.fullmatch(r'([^/ ]+)/\S+ (\S+) (\S+) \[upgradable from: ([^]]+)\]', line)
            if match:
                name, candidate, arch, installed = match.groups()
                rows.append(f'{name}:{arch} {installed} → {candidate}'[:190])
            elif line and line != 'Listing...':
                raise SystemActionError('The local APT cache returned an unrecognized update list.')
        return _page(rows, target, offset, 'available updates in the local APT cache')

    def radio(self, cancel):
        fields = self.run(['nmcli', '-t', '-f', 'WIFI-HW,WIFI', 'radio'], cancel).split(':')
        if len(fields) != 2 or any(v not in ('enabled', 'disabled', 'missing', 'unknown') for v in fields):
            raise SystemActionError('NetworkManager returned an unrecognized Wi-Fi radio state.')
        return fields

    def profiles(self, cancel):
        text = self.run(['nmcli', '-t', '-f', 'TYPE,UUID,ACTIVE,STATE,NAME', 'connection', 'show'], cancel)
        records = []
        for line in text.splitlines():
            fields = line.split(':', 4)
            if len(fields) != 5 or fields[0] not in ('wifi', '802-11-wireless'):
                continue
            _, uuid, active, state, escaped = fields
            name = re.sub(r'\\([:\\])', r'\1', escaped)
            if PROFILE_UUID.fullmatch(uuid) and name.isprintable() and name:
                records.append((uuid, name, state if active == 'yes' and state else 'inactive'))
        return sorted(records, key=lambda row: (row[1].casefold(), row[0]))

    def change_wifi(self, action, target, value, cancel, caller):
        if action == 'set_wifi_radio':
            wanted = 'enabled' if value else 'disabled'
            hardware, actual = self.radio(cancel)
            if actual != wanted:
                _active(caller)
                self.run(['nmcli', '--wait', '10', 'radio', 'wifi', 'on' if value else 'off'], cancel, timeout=12)
                hardware, actual = self.radio(cancel)
            if actual != wanted:
                raise SystemActionError(f'Wi-Fi radio reports {actual}. The requested change is unconfirmed.')
            return f'Wi-Fi radio is {actual}; hardware is {hardware}.'
        records = self.profiles(cancel)
        choices = [row for row in records if row[0].casefold() == target.casefold()]
        if not choices:
            choices = [row for row in records if row[1].casefold() == target.casefold()]
        if not choices:
            raise SystemActionError('That saved Wi-Fi profile was not found. List saved profiles to choose one.')
        if len(choices) > 1:
            ids = ', '.join(row[0] for row in choices[:8])
            raise SystemActionError(f'Several saved Wi-Fi profiles have that name. Choose a profile UUID: {ids}.')
        uuid, name, state = choices[0]
        if state != 'activated':
            if self.radio(cancel) != ['enabled', 'enabled']:
                raise SystemActionError('Wi-Fi is unavailable or turned off. Check the radio before connecting.')
            _active(caller)
            self.run(['nmcli', '--wait', '25', 'connection', 'up', 'uuid', uuid], cancel, timeout=30)
            state = next((item[2] for item in self.profiles(cancel) if item[0] == uuid), 'absent')
        if state != 'activated':
            raise SystemActionError(f'Saved Wi-Fi profile {name} is {state}. Connection is unconfirmed.')
        return f'Saved Wi-Fi profile {name} is active.'

    def audio_devices(self, cancel):
        audio = False
        part = None
        result = []
        for line in self.run(['wpctl', 'status'], cancel).splitlines():
            bare = line.strip(' │├└─\t')
            if bare in ('Audio', 'Video', 'Settings'):
                audio, part = bare == 'Audio', None
            elif bare.endswith(':') and audio:
                part = {'Sinks:': 'Output', 'Sources:': 'Input'}.get(bare)
            elif audio and part:
                match = re.fullmatch(r'(\*)?\s*(\d+)\. (.+)', bare)
                if match:
                    name = match[3].split(' [vol:', 1)[0][:120]
                    result.append(f'{part}{ " (default)" if match[1] else ""}: {name}')
        return '\n'.join(result[:22]) or 'No audio outputs or inputs were reported by PipeWire.'

    def display_outputs(self):
        result = []
        for path in sorted((self.sys / 'class/drm').glob('card*-*/status')):
            try:
                state = path.read_text().strip()
                if state not in ('connected', 'disconnected', 'unknown'):
                    continue
                enabled = (path.parent / 'enabled').read_text().strip()
                result.append(f'{path.parent.name}: {state}, {enabled}.')
            except FileNotFoundError:
                continue
        return '\n'.join(result[:32]) or 'No kernel display connectors were reported.'

    def services(self, user, query, cancel):
        scope = '--user' if user else '--system'
        lines = self.run(['systemctl', scope, 'list-units', '--all', '--type=service', '--no-legend',
                          '--plain', '--no-pager', '--full'], cancel)
        entries = {}
        for line in lines.splitlines():
            fields = line.split(None, 4)
            if len(fields) >= 4:
                entries[fields[0]] = fields[2] + '/' + fields[3]
        # Inactive, installed units can be absent from the manager's loaded set.
        unit_files = self.run(['systemctl', scope, 'list-unit-files', '--type=service', '--no-legend',
                               '--no-pager', '--full'], cancel)
        for line in unit_files.splitlines():
            fields = line.split()
            if len(fields) >= 2 and fields[0].endswith('.service'):
                entries.setdefault(fields[0], 'unit file ' + fields[1])
        matches = [(name, state) for name, state in entries.items() if not query or query.casefold() in name.casefold()]
        if not matches:
            return 'No matching services.'
        matches.sort(key=lambda item: (not item[1].startswith('failed/'), item[0]))
        return f'{len(matches)} {scope[2:]} service(s) matched.\n' + '\n'.join(
            f'{name}: {state}' for name, state in matches[:24])[:3000]

    def handoff(self, action, target, request_id, cancel, *, value=None):
        # The shell closes Chat and voice to display the native authentication dialog.
        # Once submitted, that dialog owns the pending decision and can cancel it.
        key = (request_id or object(), action, target, value)
        if action == 'set_wifi_radio':
            label = 'turn Wi-Fi ' + ('on' if value else 'off')
        else:
            label = action.replace('_', ' ') + ' ' + target
        with self.lock:
            if key in self.native:
                row = self.native[key]
                if row.get('failed'):
                    raise SystemActionError(row['result'])
                return row['result']
            if any(not row['done'].is_set() for row in self.native.values()):
                raise SystemActionError('An administrative request is still pending. Check admin_status.')
            _active(cancel)
            row = {'done': threading.Event(),
                   'result': f'Pending native request to {label}. Check the desktop for an authorization dialog. Ask for its status afterwards.'}
            self.native[key] = row
            if len(self.native) > 32:
                self.native.popitem(last=False)

        def finish():
            native_cancel = threading.Event()
            failed = False
            try:
                if action in WIFI_CHANGES:
                    result = self.change_wifi(action, target, value, native_cancel, cancel)
                elif action == 'set_timezone':
                    result = self.clock(target, native_cancel, cancel)
                else:
                    result = self.change_service(action, target, native_cancel, cancel)
            except SystemActionError as error:
                failed = True
                result = str(error)
            except (OSError, ValueError, KeyError):
                failed = True
                result = 'The native manager could not confirm the result. Check the current machine state.'
            with self.lock:
                row['failed'] = failed
                row['result'] = f'{label}: {result}'
                row['done'].set()

        try:
            threading.Thread(target=finish, name='companion-native-authorization', daemon=True).start()
        except RuntimeError:
            with self.lock:
                self.native.pop(key, None)
            raise SystemActionError('The native request could not be started.') from None
        row['done'].wait(.25)
        with self.lock:
            if row.get('failed'):
                raise SystemActionError(row['result'])
            return row['result']

    def change_service(self, action, name, cancel, caller=None):
        verb, scope, _ = action.split('_')
        def state():
            props = _properties(self.run(['systemctl', '--' + scope, 'show', '--no-pager',
                                          '--property=Id,LoadState,ActiveState,SubState,Job,InvocationID,FragmentPath',
                                          '--', name], cancel))
            if props.get('LoadState') != 'loaded' or not props.get('ActiveState'):
                raise SystemActionError(f'That service is unavailable in the {scope} manager.')
            return props

        expected = 'inactive' if verb == 'stop' else 'active'
        props = state()
        if props['ActiveState'] == expected and verb != 'restart' and not props.get('Job'):
            return f'{name}: {props["ActiveState"]}/{props.get("SubState", "unknown")}.'
        old_id = props.get('InvocationID')
        if scope == 'system':
            fragment = Path(props.get('FragmentPath', ''))
            if fragment.suffix != '.service' or not any(
                fragment.is_relative_to(root) for root in ('/usr/lib/systemd/system', '/lib/systemd/system', '/etc/systemd/system')
            ):
                raise SystemActionError('Choose an installed system service with a persistent unit file.')
            _active(caller if caller is not None else cancel)
            self.run(['busctl', '--system', '--allow-interactive-authorization=yes', '--timeout=60s',
                      'call', 'org.freedesktop.systemd1', '/org/freedesktop/systemd1',
                      'org.freedesktop.systemd1.Manager', verb.title() + 'Unit', 'ss', name, 'fail'], cancel, timeout=65)
        else:
            self.run(['systemctl', '--user', '--no-ask-password', verb, '--', name], cancel, timeout=15)
        deadline = time.monotonic() + 6
        while True:
            props = state()
            active = props['ActiveState']
            if not props.get('Job'):
                if active == expected and (verb != 'restart' or props.get('InvocationID') != old_id):
                    return f'{name}: {active}/{props.get("SubState", "unknown")}.'
                if active == 'failed':
                    break
            if time.monotonic() >= deadline:
                break
            if cancel.wait(.15):
                _active(cancel)
        raise SystemActionError(f'{name} reads {active}/{props.get("SubState", "unknown")}. Check its state before retrying.')

    def media(self, action, target, cancel, request_id):
        def bus(*args):
            return self.run(['busctl', '--user', '--json=short', *args], cancel)
        names = json.loads(bus('call', 'org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus', 'ListNames'))
        players = sorted(name[len(PLAYER_PREFIX):] for name in names['data'][0] if name.startswith(PLAYER_PREFIX))
        if not players:
            if action == 'media_players':
                return 'No running media player advertises playback controls.'
            raise SystemActionError('The requested media player is unavailable.')

        def prop(player, key):
            return json.loads(bus('get-property', PLAYER_PREFIX + player, PLAYER_PATH, PLAYER_INTERFACE, key))['data']

        def status(player):
            current = prop(player, 'PlaybackStatus')
            if current not in ('Playing', 'Paused', 'Stopped'):
                raise SystemActionError('The media player returned an unknown playback state.')
            return current

        if action == 'media_players':
            return '\n'.join(f'{player}: {status(player)}' for player in players[:10])[:3000]
        if target is None and len(players) > 1:
            raise SystemActionError('Choose which media player to control: ' + ', '.join(players[:10])[:1800])
        player = target or players[0]
        if player not in players:
            raise SystemActionError('The requested media player is unavailable.')
        if action in ('next_track', 'previous_track'):
            direction = 'Next' if action == 'next_track' else 'Previous'
            if prop(player, 'CanGo' + direction) is not True:
                raise SystemActionError(f'{player} does not currently support {direction.lower()}.')
            def current_track():
                metadata = prop(player, 'Metadata')
                return tuple(metadata.get(key, {}).get('data') for key in ('mpris:trackid', 'xesam:title', 'xesam:artist'))

            original = current_track()
            key = (request_id, action, player)
            with self.lock:
                if request_id and key in self.track_changes:
                    return self.track_changes[key]
                result = f'{player}: the {direction.lower()} request is unconfirmed. Inspect playback before another request.'
                if request_id:
                    self.track_changes[key] = result
                    if len(self.track_changes) > 128:
                        self.track_changes.popitem(last=False)
            bus('call', PLAYER_PREFIX + player, PLAYER_PATH, PLAYER_INTERFACE, direction)
            for _ in range(5):
                if current_track() != original:
                    result = f'{player}: track changed after {direction.lower()}.'
                    break
                if cancel.wait(.08):
                    _active(cancel)
            with self.lock:
                if request_id:
                    self.track_changes[key] = result
            return result

        expected = 'Playing' if action == 'play' else 'Paused'
        actual = status(player)
        if actual != expected:
            bus('call', PLAYER_PREFIX + player, PLAYER_PATH, PLAYER_INTERFACE, action.title())
            # Players may acknowledge a command before publishing the new property.
            for _ in range(5):
                actual = status(player)
                if actual == expected:
                    break
                if cancel.wait(.08):
                    _active(cancel)
        summary = f'{player}: {actual}.'
        if actual != expected:
            raise SystemActionError(summary + ' The requested playback state is unconfirmed.')
        return summary

    def clock(self, zone, cancel, caller=None):
        if zone:
            _active(caller if caller is not None else cancel)
            self.run(['busctl', '--system', '--allow-interactive-authorization=yes', '--timeout=60s',
                      'call', 'org.freedesktop.timedate1', '/org/freedesktop/timedate1',
                      'org.freedesktop.timedate1', 'SetTimezone', 'sb', zone, 'true'], cancel, timeout=65)
        properties = self.run(['timedatectl', 'show'], cancel)
        state = _properties(properties)
        current = state.get('Timezone')
        if not current:
            raise SystemActionError('The system time zone is unavailable.')
        if zone and current != zone:
            raise SystemActionError(f'The system reports {current}. The requested time zone is unconfirmed.')
        return f'Time zone: {current}. Network time: {state.get("NTP", "unknown")}. Synchronized: {state.get("NTPSynchronized", "unknown")}.'
