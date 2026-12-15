import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from import_packages import import_packages


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.dest, self.src = self.root / 'archive', self.root / 'packages'
        self.src.mkdir()
        self.dest.mkdir()
        self.build = self.root / 'build'
        (self.build / 'DEBIAN').mkdir(parents=True)

    def deb(self, name, text, version='1'):
        (self.build / 'DEBIAN/control').write_text(
            f'Package: des-example\nVersion: {version}\nArchitecture: all\n'
            'Maintainer: Tests <test@example.org>\nDescription: Sample package\n')
        (self.build / 'example').write_text(text)
        subprocess.run(['dpkg-deb', '--build', self.build, self.src / name], check=True, capture_output=True)

    def test_repeat_or_rename_cannot_replace_a_release(self):
        self.deb('old.deb', 'one')
        import_packages(self.src, self.dest, None)
        import_packages(self.src, self.dest, None)
        self.deb('changed.deb', 'two')
        with self.assertRaisesRegex(ValueError, 'Raise the version'):
            import_packages(self.src, self.dest, None)
        self.assertEqual([p.name for p in self.dest.iterdir()], ['old.deb'])

    def test_the_entire_batch_is_checked_before_publication(self):
        self.deb('a.deb', 'next', '2')
        self.deb('b.deb', 'other')
        ledger = self.root / 'ledger'
        ledger.write_text(json.dumps({'packages': [dict(package='des-example', version='1',
                                                        architecture='all', sha256='0'*64)]}))
        with self.assertRaisesRegex(ValueError, 'DesOS'):
            import_packages(self.src, self.dest, ledger)
        self.assertEqual(list(self.dest.iterdir()), [])
