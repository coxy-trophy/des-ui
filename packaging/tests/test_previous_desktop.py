"""Exercise the dpkg hook sequence inside a temporary package root."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1] / 'des-ui'


class PreviousDesktopTests(unittest.TestCase):
    def test_upgrades_publish_a_pair_and_purge_removes_it(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            programs = root / 'usr/bin'
            programs.mkdir(parents=True)
            previous = root / 'usr/lib/des-ui/previous'
            env = dict(os.environ, DPKG_ROOT=folder)
            def hook(name, action):
                subprocess.run([SCRIPTS / name, action], env=env, check=True)
            sums = root / 'var/lib/dpkg/info/des-ui.md5sums'
            sums.parent.mkdir(parents=True)
            def installed(version):
                for program in ('des-ui', 'des-comp'):
                    file = programs / program
                    file.write_text('DES_UI_SESSION_READY ' + program + ' ' + version)
                    file.chmod(0o755)
                sums.write_text(''.join(hashlib.md5(f.read_bytes()).hexdigest() + '  usr/bin/' + f.name + '\n'
                                        for f in sorted(programs.iterdir())))
            installed('first')
            hook('preinst', 'install')
            self.assertFalse(previous.exists())
            hook('preinst', 'upgrade')
            installed('second')
            first = previous.resolve()
            self.assertEqual((previous / 'des-ui').read_text(), 'DES_UI_SESSION_READY des-ui first')
            self.assertEqual((previous / 'des-comp').read_text(), 'DES_UI_SESSION_READY des-comp first')
            # A partially unpacked pair and an unused upgrade must leave the working pair available.
            (programs / 'des-ui').write_text('DES_UI_SESSION_READY interrupted')
            hook('preinst', 'upgrade')
            self.assertEqual(previous.resolve(), first)
            installed('second')
            hook('preinst', 'upgrade')
            self.assertEqual(previous.resolve(), first)
            fixture = root / 'tools'
            fixture.mkdir()
            pidof = fixture / 'pidof'
            pidof.write_text('#!/bin/sh\ncase "$1" in des-ui) echo 10;; des-comp) echo 11;; esac\n')
            pidof.chmod(0o755)
            env['PATH'] = str(fixture) + ':' + env['PATH']
            for pid, name in [('10', 'des-ui'), ('11', 'des-comp')]:
                path = root / 'proc' / pid / 'exe'
                path.parent.mkdir(parents=True)
                path.symlink_to(programs / name)
            hook('preinst', 'upgrade')
            self.assertFalse(first.exists())
            (programs / 'des-ui').write_text('no readiness handshake')
            hook('preinst', 'upgrade')
            self.assertEqual((previous / 'des-ui').read_text(), 'DES_UI_SESSION_READY des-ui second')
            hook('postrm', 'upgrade')
            self.assertTrue(previous.is_dir())
            hook('postrm', 'purge')
            self.assertFalse(os.path.lexists(previous))
