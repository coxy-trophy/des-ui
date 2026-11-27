"""Build package staging trees in a temporary repo, without installing anything."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class PackagingTests(unittest.TestCase):
    def test_desktop_package_contains_hand_control_and_its_dependencies(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ("packaging", "session", "themes", "companion", "scripts", "branding"):
                shutil.copytree(ROOT / name, root / name,
                                ignore=shutil.ignore_patterns("tests", "__pycache__"))
            (root / "shell").mkdir()
            shutil.copyfile(ROOT / "shell/Cargo.toml", root / "shell/Cargo.toml")
            for name in ("README.md", "LICENSE"):
                shutil.copyfile(ROOT / name, root / name)
            release = root / "target/release"
            release.mkdir(parents=True)
            for name in ("des-ui", "des-ui-ctl", "des-comp", "des-portal", "des-hands", "des-music", "des-connectd", "des-connect-ctl"):
                path = release / name
                path.write_text("#!/bin/sh\nexit 0\n")
                path.chmod(0o755)
            (release / "des-comp").write_text('''#!/bin/sh
set -eu
if [ "${1:-}" = --write-cursor-theme ]; then
    mkdir -p "$2/cursors"
    printf '[Icon Theme]\\nName=DEs-UI\\n' >"$2/index.theme"
    printf Xcur >"$2/cursors/default"
fi
''')
            tools = root / "tools"
            tools.mkdir()
            mocks = {
                "dpkg": "echo amd64",
                "dpkg-shlibdeps": 'case "$*" in *des-hands*) echo "shlibs:Depends=libhand-test1";; *) echo "shlibs:Depends=libbase-test1";; esac',
                "dpkg-deb": '''
set -eu
for arg; do
    case "$arg" in
        */des-ui)
            test -s "$arg/usr/share/des-ui/companion/service.py" || { echo 'companion service missing' >&2; exit 1; }
            test -s "$arg/usr/share/des-ui/companion/voice.py" || { echo 'companion voice missing' >&2; exit 1; }
            test -s "$arg/usr/share/des-ui/companion/desktop.py" || { echo 'companion desktop actions missing' >&2; exit 1; }
            test -s "$arg/usr/share/des-ui/companion/wake.py" || { echo 'companion wake listener missing' >&2; exit 1; }
            test -s "$arg/usr/share/des-ui/companion/filesystem.py" || { echo 'companion file access missing' >&2; exit 1; }
            test -s "$arg/usr/share/des-ui/companion/office_documents.py" || { echo 'companion document support missing' >&2; exit 1; }
            test -s "$arg/usr/share/des-ui/companion/file_recovery.py" || { echo 'companion file recovery missing' >&2; exit 1; }
            test -s "$arg/usr/share/des-ui/companion/terminal_sessions.py" || { echo 'companion terminal sessions missing' >&2; exit 1; }
            test -s "$arg/usr/share/des-ui/companion/browser_actions.py" || { echo 'companion browser actions missing' >&2; exit 1; }
            grep -q '^org.freedesktop.impl.portal.FileChooser=des-ui;gtk$' "$arg/usr/share/xdg-desktop-portal/des-ui-portals.conf" || { echo 'desktop file chooser routing missing' >&2; exit 1; }
            grep -q '^Recommends: .*libpocketsphinx5, pocketsphinx-en-us' "$arg/DEBIAN/control" || { echo 'companion wake packages missing' >&2; exit 1; }
            test ! -e "$arg/usr/share/des-ui/companion/test_service.py" || { echo 'companion tests packaged' >&2; exit 1; }
            grep -q '^Depends: .*python3-websocket' "$arg/DEBIAN/control" || { echo 'companion websocket dependency missing' >&2; exit 1; }
            grep -q '^Depends: .*gir1.2-atspi-2.0' "$arg/DEBIAN/control" || { echo 'companion accessibility dependency missing' >&2; exit 1; }
            grep -q '^Depends: .*xdg-utils' "$arg/DEBIAN/control" || { echo 'default document opener dependency missing' >&2; exit 1; }
            test -x "$arg/usr/bin/des-hands" || { echo 'hand control missing from package' >&2; exit 1; }
            test -s "$arg/usr/share/icons/DEs-UI/cursors/default" || { echo 'cursor theme missing from package' >&2; exit 1; }
            grep -q '^Name=DEs-UI' "$arg/usr/share/icons/DEs-UI/index.theme" || { echo 'cursor theme metadata missing' >&2; exit 1; }
            grep -q '^Depends: .*libhand-test1' "$arg/DEBIAN/control" || { echo 'hand dependencies missing' >&2; exit 1; }
            ;;
    esac
done
for last; do :; done
touch "$last"
''',
            }
            for name, script in mocks.items():
                path = tools / name
                path.write_text("#!/bin/sh\n" + script + "\n")
                path.chmod(0o755)
            env = dict(os.environ, PATH=str(tools) + ":" + os.environ["PATH"],
                       DEB_MAINTAINER="Test <test@example.invalid>")
            result = subprocess.run(["sh", "packaging/build-deb.sh", "--no-build"],
                                    cwd=root, env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            # desos-dev's versions name the packages; anything else is refused.
            dev = "0.2.0+dev202611141200.gabcdef123"
            result = subprocess.run(["sh", "packaging/build-deb.sh", "--no-build"], cwd=root,
                                    env=dict(env, DESUI_DEB_VERSION=dev), capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((root / f"target/deb/des-ui_{dev}_amd64.deb").exists())
            for bad in ("x1", "1.0;rm", "1.0 2"):
                result = subprocess.run(["sh", "packaging/build-deb.sh", "--no-build"], cwd=root,
                                        env=dict(env, DESUI_DEB_VERSION=bad), capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0, bad)

    def test_uninstall_removes_hand_control(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            mock = root / "sudo"
            mock.write_text('#!/bin/sh\nprintf "%s\\n" "$@" >> "$REMOVAL_LOG"\n')
            mock.chmod(0o755)
            log = root / "removals"
            env = dict(os.environ, PATH=str(root) + ":" + os.environ["PATH"], REMOVAL_LOG=str(log))
            subprocess.run(["sh", str(ROOT / "uninstall.sh")], env=env, check=True, capture_output=True)
            self.assertIn("/usr/local/bin/des-hands", log.read_text().splitlines())
            self.assertIn("/usr/local/share/icons/DEs-UI", log.read_text().splitlines())
            self.assertIn("/usr/local/share/icons/hicolor/scalable/apps/des-ui.svg", log.read_text().splitlines())
            self.assertIn("/usr/local/share/applications/des-files.desktop", log.read_text().splitlines())
