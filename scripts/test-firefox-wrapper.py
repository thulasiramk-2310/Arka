#!/usr/bin/env python3
"""Check sandbox launch arguments using a fake bwrap and temporary home."""
import fcntl
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[1]
APP_ID = 'org.arka.SandboxedFirefox'
HOST_BUS = f'/run/user/{os.getuid()}/bus'


def host_has_portal_inputs():
    """The wrapper starts the portal proxy only where the proxy program, the session bus and the portal's document folder exist."""
    if not os.path.isdir(f'/run/user/{os.getuid()}/doc/by-app/{APP_ID}'):
        return False
    try:
        return os.access('/usr/bin/xdg-dbus-proxy', os.X_OK) and stat.S_ISSOCK(os.stat(HOST_BUS).st_mode)
    except OSError:
        return False


PORTAL = host_has_portal_inputs()
needs_portal = unittest.skipUnless(PORTAL, 'xdg-dbus-proxy or the session bus is not available here')


def same_launch(args):
    """The proxy socket name carries the wrapper's process id; drop it to compare two launches."""
    return [re.sub(r'proxy-\d+$', 'proxy-PID', a) for a in args]


def PROFILE_REL(home):
    return home / '.local' / 'share' / 'arka-firefox'


def CACHE_REL(home):
    return home / '.cache' / 'arka-firefox'


def real_bwrap_works():
    """The tests that run the real bubblewrap need user namespaces and the system folders the wrapper binds."""
    try:
        return subprocess.run(['bwrap', '--ro-bind', '/usr', '/usr', '--ro-bind', '/lib', '/lib', '--ro-bind', '/lib64', '/lib64',
                               '--ro-bind', '/bin', '/bin', '/bin/true'], capture_output=True, timeout=10).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


class WrapperTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='arka-browser-test-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.home = self.root / 'home with spaces'
        self.home.mkdir()
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        fake = self.bin / 'bwrap'
        # Stands in for bubblewrap: prints the arguments (the proxy's call goes to the pipe the
        # wrapper reads its ready byte from), logs every call, and saves /.flatpak-info.
        fake.write_text("""#!/usr/bin/python3
import json, os, sys, time
args = sys.argv[1:]
with open(os.environ['FAKE_LOG'], 'a') as log:
    log.write(json.dumps(args) + '\\n')
if '/.flatpak-info' in args:
    fd = int(args[args.index('/.flatpak-info') - 1])
    with open(os.environ['FAKE_INFO'], 'wb') as info:
        info.write(os.read(fd, 4096))
if 'xdg-dbus-proxy' in ' '.join(args) and os.environ.get('FAKE_PROXY_FAILS'):
    sys.exit(1)
print(json.dumps(args), flush=True)
if '--info-fd' in args:
    # The proxy's sandbox: reports its process number and runs until the wrapper stops it.
    os.write(int(args[args.index('--info-fd') + 1]), json.dumps({'child-pid': os.getpid()}).encode())
    time.sleep(10)
""")
        fake.chmod(0o755)
        # Stands in for the desktop's answer about light or dark.
        busctl = self.bin / 'busctl'
        busctl.write_text('#!/bin/sh\n[ -n "$FAKE_SCHEME" ] || exit 1\necho "v u $FAKE_SCHEME"\n')
        busctl.chmod(0o755)
        self.wrapper = Path(os.environ.get('ARKA_BROWSER_WRAPPER_SOURCE',
            Path(__file__).resolve().parents[1] / 'arkaos-firefox'))
        self.env = dict(os.environ, HOME=str(self.home), WAYLAND_DISPLAY='wayland-0',
                        PATH=str(self.bin) + ':/usr/bin:/bin', ARKA_TEST_SECRET='synthetic-secret',
                        FAKE_LOG=str(self.root / 'calls.jsonl'), FAKE_INFO=str(self.root / 'flatpak-info'))

    def run_wrapper(self, *args):
        return subprocess.run(['bash', str(self.wrapper), *args], env=self.env,
                              capture_output=True, text=True, timeout=5)

    @staticmethod
    def pairs(args, flag):
        return [(args[i + 1], args[i + 2]) for i, arg in enumerate(args) if arg == flag]

    def binds(self, args):
        """The writable binds other than the filtered portal socket and the document folder."""
        return [(src, dst) for src, dst in self.pairs(args, '--bind') if dst not in (HOST_BUS, f"/run/user/{os.getuid()}/doc")]

    def calls(self):
        """Every bubblewrap call the wrapper made: the proxy's first (if any), then the browser's."""
        return [json.loads(line) for line in (self.root / 'calls.jsonl').read_text().splitlines()]

    def test_environment_is_allowlisted_and_capabilities_are_dropped(self):
        result = self.run_wrapper('https://example.invalid/')
        self.assertEqual(result.returncode, 0, result.stderr)
        args = json.loads(result.stdout)
        self.assertIn('--clearenv', args)
        self.assertEqual(args[args.index('--cap-drop') + 1], 'ALL')
        names = {args[i + 1] for i, value in enumerate(args) if value == '--setenv'}
        expected = {'PATH', 'HOME', 'LANG', 'LC_ALL', 'XDG_RUNTIME_DIR',
                    'WAYLAND_DISPLAY', 'MOZ_ENABLE_WAYLAND', 'PULSE_SERVER'}
        if PORTAL:
            expected.add('DBUS_SESSION_BUS_ADDRESS')
        self.assertEqual(names, expected)
        self.assertNotIn('synthetic-secret', args)
        self.assertIn('--new-session', args)

    def test_audio_sockets_and_server_are_explicit_without_exposing_runtime_directory(self):
        self.env['PULSE_SERVER'] = 'tcp:untrusted.invalid'
        args = json.loads(self.run_wrapper().stdout)
        runtime = f'/run/user/{os.getuid()}'
        binds = self.pairs(args, '--bind-try')
        for socket in [f'{runtime}/pulse/native', f'{runtime}/pipewire-0']:
            self.assertIn((socket, socket), binds)
        self.assertNotIn((runtime, runtime), binds)
        self.assertNotIn((f'{runtime}/pulse', f'{runtime}/pulse'), binds)
        pos = args.index('PULSE_SERVER')
        self.assertEqual(args[pos + 1], f'unix:{runtime}/pulse/native')
        self.assertNotIn('tcp:untrusted.invalid', args)

    def test_downloads_symlink_cannot_expose_the_whole_home(self):
        (self.home / 'Downloads').symlink_to(self.home, target_is_directory=True)
        result = self.run_wrapper()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('symlink', result.stderr)
        self.assertEqual(result.stdout, '')

    def test_downloads_symlink_to_another_directory_is_rejected(self):
        outside = self.root / 'outside'
        outside.mkdir()
        (self.home / 'Downloads').symlink_to(outside, target_is_directory=True)
        self.assertNotEqual(self.run_wrapper().returncode, 0)

    def test_the_profile_is_one_folder_bound_at_mozilla_and_forget_binds_nothing(self):
        args = json.loads(self.run_wrapper().stdout)
        profile = PROFILE_REL(self.home)
        self.assertIn((str(profile), str(self.home / '.config' / 'mozilla')), self.binds(args))
        self.assertIn((str(CACHE_REL(self.home)), str(self.home / '.cache' / 'mozilla')), self.binds(args))
        self.assertEqual(stat.S_IMODE(profile.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(CACHE_REL(self.home).stat().st_mode), 0o700)
        self.assertNotIn('--no-remote', args)
        forget = json.loads(self.run_wrapper('--forget', 'https://example.invalid/').stdout)
        self.assertEqual(self.binds(forget), [(str(self.home / 'Downloads'),) * 2])
        self.assertEqual(forget[-3:], ['/usr/bin/firefox-unwrapped', '--no-remote', 'https://example.invalid/'])
        self.assertFalse(any('arka-firefox' in a for a in forget))

    def test_forget_also_works_in_front_of_shell(self):
        args = json.loads(self.run_wrapper('--forget', '--shell', '-c', 'true').stdout)
        self.assertEqual(self.binds(args), [(str(self.home / 'Downloads'),) * 2])
        self.assertEqual(args[-3:], ['/bin/bash', '-c', 'true'])

    def test_a_profile_folder_that_is_a_symlink_is_refused(self):
        for target in [self.home, self.root / 'outside']:
            target.mkdir(exist_ok=True)
            share = self.home / '.local' / 'share'
            share.mkdir(parents=True, exist_ok=True)
            link = share / 'arka-firefox'
            link.symlink_to(target, target_is_directory=True)
            result = self.run_wrapper()
            self.assertNotEqual(result.returncode, 0, target)
            self.assertIn('symlink', result.stderr)
            self.assertEqual(result.stdout, '')
            link.unlink()

    def test_a_cache_folder_that_is_a_symlink_is_refused(self):
        (self.home / '.cache').mkdir()
        CACHE_REL(self.home).symlink_to(self.home, target_is_directory=True)
        result = self.run_wrapper()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('symlink', result.stderr)
        self.assertEqual(result.stdout, '')

    def look(self, scheme=None, saved=None):
        self.env['FAKE_SCHEME'] = scheme or ''
        if saved:
            (self.home / '.config').mkdir(exist_ok=True)
            (self.home / '.config' / 'arka-look').write_text(saved + '\n')
        args = json.loads(self.run_wrapper().stdout)
        return args[args.index('GTK_THEME') + 1] if 'GTK_THEME' in args else None

    def test_dark_follows_the_desktop_and_then_the_saved_look(self):
        self.assertIsNone(self.look())
        self.assertEqual(self.look('1'), 'Adwaita:dark')
        self.assertIsNone(self.look('2'))
        self.assertEqual(self.look(saved='dark'), 'Adwaita:dark')
        self.assertIsNone(self.look('2', saved='dark'), "the desktop's answer wins")
        self.assertIsNone(self.look(saved='light'))

    def test_the_only_devices_are_one_render_node_and_the_unopenable_display_node(self):
        args = json.loads(self.run_wrapper().stdout)
        devices = self.pairs(args, '--dev-bind')
        self.assertLessEqual(len(devices), 1)
        for src, dst in devices:
            self.assertEqual(src, dst)
            self.assertRegex(src, r'^/dev/dri/renderD\d+$')
        for src, dst in self.pairs(args, '--ro-bind-try'):
            self.assertFalse(src.startswith('/dev/') and not re.match(r'/dev/dri/card\d+$', src), src)
            if src.startswith('/sys/'):
                self.assertIn(os.path.basename(src), ['uevent', 'vendor', 'device', 'subsystem_vendor',
                                                      'subsystem_device', 'revision', 'class'])
        self.assertNotIn('/sys', [src for flag in ['--bind', '--ro-bind'] for src, _ in self.pairs(args, flag)])

    def test_a_parent_folder_that_points_outside_the_home_is_refused(self):
        outside = self.root / 'outside'
        outside.mkdir()
        (self.home / '.local').symlink_to(outside, target_is_directory=True)
        result = self.run_wrapper()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('outside', result.stderr)
        self.assertEqual(result.stdout, '')

    def test_a_loose_profile_folder_is_made_private(self):
        profile = PROFILE_REL(self.home)
        profile.mkdir(parents=True, mode=0o755)
        profile.chmod(0o755)
        self.assertEqual(self.run_wrapper().returncode, 0)
        self.assertEqual(stat.S_IMODE(profile.stat().st_mode), 0o700)

    def test_socket_path_cannot_request_arbitrary_host_binds(self):
        for name in ['../../other', '/tmp/socket', '..', '']:
            if not name:
                continue  # An empty value intentionally selects wayland-0.
            self.env['WAYLAND_DISPLAY'] = name
            self.assertNotEqual(self.run_wrapper().returncode, 0, name)

    def test_shell_and_browser_use_the_same_boundary(self):
        normal = json.loads(self.run_wrapper().stdout)
        shell = json.loads(self.run_wrapper('--shell', '-c', 'true').stdout)
        self.assertEqual(same_launch(normal[:-1]), same_launch(shell[:-3]))
        self.assertEqual(shell[-3:], ['/bin/bash', '-c', 'true'])

    def test_browser_arguments_are_preserved_without_shell_evaluation(self):
        url = 'https://example.invalid/;touch /tmp/never-run'
        args = json.loads(self.run_wrapper(url).stdout)
        self.assertEqual(args[-1], url)
        self.assertEqual(self.binds(args), [(str(self.home / 'Downloads'),) * 2, (str(PROFILE_REL(self.home)), str(self.home / '.config' / 'mozilla')),
                                            (str(CACHE_REL(self.home)), str(self.home / '.cache' / 'mozilla'))])

    def test_host_buses_are_never_bound_and_the_namespaces_stay(self):
        runtime = f'/run/user/{os.getuid()}'
        args = json.loads(self.run_wrapper().stdout)
        joined = '\n'.join(args)
        self.assertNotIn('/run/dbus', joined)
        self.assertNotIn('/var/run', joined)
        self.assertNotIn('/.flatpak-info', joined)
        for flag in ['--bind', '--bind-try', '--ro-bind', '--ro-bind-try']:
            self.assertNotIn(HOST_BUS, [src for src, _ in self.pairs(args, flag)])
        expected = [f'{runtime}/wayland-0', f'{runtime}/pipewire-0', f'{runtime}/pulse/native']
        self.assertEqual(sorted(dst for _, dst in self.pairs(args, '--bind-try')), sorted(expected))
        self.assertEqual(sorted(a for a in args if a.startswith('--unshare') or a == '--share-net'),
                         ['--unshare-ipc', '--unshare-pid', '--unshare-uts'])
        self.assertIn('--die-with-parent', args)
        etc = sorted(dst for _, dst in self.pairs(args, '--ro-bind-try') if not dst.startswith(('/sys/', '/dev/dri/')))
        self.assertEqual(etc, sorted('/etc/' + n for n in [
            'resolv.conf', 'hosts', 'nsswitch.conf', 'ssl', 'pki', 'fonts', 'localtime',
            'ld.so.cache', 'ld.so.conf.d', 'alternatives']))
        tmpfs = [args[i + 1] for i, arg in enumerate(args) if arg == '--tmpfs']
        self.assertEqual(tmpfs, ['/etc', '/tmp', '/run', '/home', '/root'])

    @needs_portal
    def test_the_browser_gets_only_the_filtered_socket_and_the_document_folder(self):
        args = json.loads(self.run_wrapper().stdout)
        runtime = f'/run/user/{os.getuid()}'
        socks = [src for src, dst in self.pairs(args, '--bind') if dst == HOST_BUS]
        self.assertEqual(len(socks), 1)
        self.assertRegex(socks[0], rf'^{runtime}/arkaos-firefox/proxy-\d+$')
        self.assertEqual(args[args.index('DBUS_SESSION_BUS_ADDRESS') + 1], f'unix:path={HOST_BUS}')
        self.assertIn((f'{runtime}/doc/by-app/{APP_ID}', f'{runtime}/doc'), self.pairs(args, '--bind'))
        # The identity file belongs to the proxy alone.
        self.assertNotIn('/.flatpak-info', args)
        self.assertNotIn('--ro-bind-data', args)

    @needs_portal
    def test_the_proxy_runs_in_its_own_bubblewrap_as_the_named_app_with_a_narrow_filter(self):
        self.run_wrapper()
        proxy, browser = self.calls()
        self.assertEqual(browser[-1], '/usr/bin/firefox-unwrapped')
        self.assertEqual(self.pairs(proxy, '--ro-bind-data')[0][1], '/.flatpak-info')
        self.assertEqual((self.root / 'flatpak-info').read_text().splitlines()[:2],
                         ['[Application]', f'name={APP_ID}'])
        self.assertIn('--die-with-parent', proxy)
        self.assertEqual(proxy[proxy.index('--cap-drop') + 1], 'ALL')
        self.assertIn(('/usr', '/usr'), self.pairs(proxy, '--ro-bind'))
        # Nothing of the user's home or Downloads is in the proxy's view.
        self.assertNotIn(str(self.home), ' '.join(proxy))
        rest = proxy[proxy.index('/usr/bin/xdg-dbus-proxy'):]
        self.assertEqual(rest[1], '--fd=1')
        self.assertEqual(rest[2], f'unix:path={HOST_BUS}')
        self.assertRegex(rest[3], r'/arkaos-firefox/proxy-\d+$')
        portal = 'org.freedesktop.portal.Desktop'
        path = '@/org/freedesktop/portal/desktop'
        self.assertEqual(sorted(rest[4:]), sorted([
            '--filter',
            f'--call={portal}=org.freedesktop.portal.FileChooser.*{path}',
            f'--call={portal}=org.freedesktop.DBus.Properties.Get{path}',
            f'--broadcast={portal}=org.freedesktop.portal.Request.*@/org/freedesktop/portal/desktop/request/*',
            '--own=org.mozilla.firefox.*']))

    def test_the_proxy_rules_in_the_script_are_exactly_the_known_list(self):
        text = self.wrapper.read_text()
        block = text[text.index('local rules=(') + len('local rules=('):]
        block = block[:block.index('\n    )\n')]
        lines = [line.strip().strip("'") for line in block.splitlines() if line.strip()]
        portal = 'org.freedesktop.portal.Desktop'
        path = '@/org/freedesktop/portal/desktop'
        self.assertEqual(lines, [
            '--filter',
            f'--call={portal}=org.freedesktop.portal.FileChooser.*{path}',
            f'--call={portal}=org.freedesktop.DBus.Properties.Get{path}',
            f'--broadcast={portal}=org.freedesktop.portal.Request.*@/org/freedesktop/portal/desktop/request/*'])
        self.assertNotIn('--see', text)
        self.assertNotIn('--talk', text)
        self.assertEqual(re.findall(r"--own=\S+", text), ["--own=org.mozilla.firefox.*')"])

    @needs_portal
    def test_without_a_working_proxy_the_browser_starts_with_no_bus(self):
        self.env['FAKE_PROXY_FAILS'] = '1'
        result = self.run_wrapper('https://example.invalid/')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('using the browser file dialog', result.stderr)
        args = json.loads(result.stdout)
        self.assertNotIn('DBUS_SESSION_BUS_ADDRESS', args)
        self.assertNotIn(HOST_BUS, args)
        self.assertEqual(args[-2:], ['/usr/bin/firefox-unwrapped', 'https://example.invalid/'])
        self.assertEqual(list((Path(HOST_BUS).parent / 'arkaos-firefox').glob('proxy-*')), [])

    @needs_portal
    def test_a_second_start_waits_for_the_first_to_be_reachable(self):
        lock = Path(f'/run/user/{os.getuid()}/arkaos-firefox/start.lock')
        self.run_wrapper()  # makes the folder and the lock file
        self.assertTrue(lock.is_file())
        with open(lock, 'w') as held:
            fcntl.flock(held, fcntl.LOCK_EX)  # a Firefox that is still starting
            second = subprocess.Popen(['bash', str(self.wrapper)], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            with self.assertRaises(subprocess.TimeoutExpired):
                second.wait(timeout=1.5)
            # A forgetting window never joins another, so it has nothing to wait for.
            self.assertEqual(self.run_wrapper('--forget').returncode, 0)
        out, _ = second.communicate(timeout=5)
        self.assertEqual(second.returncode, 0)
        self.assertIn('--clearenv', json.loads(out))

    def test_policies_save_the_session_less_often_and_unload_tabs_under_memory_pressure(self):
        prefs = json.loads((REPO / 'firefox-policies.json').read_text())['policies']['Preferences']
        # Status "default": the user can still change them in about:config.
        self.assertEqual(prefs['browser.sessionstore.interval'], {'Value': 60000, 'Status': 'default'})
        self.assertEqual(prefs['browser.tabs.unloadOnLowMemory'], {'Value': True, 'Status': 'default'})
        for name, pref in prefs.items():
            self.assertEqual(sorted(pref), ['Status', 'Value'], name)
            self.assertEqual(pref['Status'], 'default', name)

    def test_policies_send_the_file_dialog_through_the_portal(self):
        policies = json.loads((REPO / 'firefox-policies.json').read_text())['policies']
        self.assertEqual(policies['Preferences']['widget.use-xdg-desktop-portal.file-picker'],
                         {'Value': 1, 'Status': 'default'})

    def test_fedora_start_page_tile_and_bookmarks_are_off_and_can_be_changed(self):
        policies = json.loads((REPO / 'firefox-policies.json').read_text())['policies']
        self.assertIs(policies['NoDefaultBookmarks'], True)
        self.assertEqual(policies['Preferences']['browser.startup.homepage'], {'Value': 'about:home', 'Status': 'default'})
        self.assertEqual(policies['Preferences']['browser.newtabpage.pinned'], {'Value': '[]', 'Status': 'default'})


@unittest.skipUnless(real_bwrap_works(), 'bubblewrap cannot run here')
class RealSandboxTests(unittest.TestCase):
    """The wrapper with the real bubblewrap: what a browser inside would see and keep."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='arka-browser-real-')
        self.addCleanup(self.temp.cleanup)
        self.home = Path(self.temp.name) / 'home'
        self.home.mkdir()
        (self.home / 'secret.txt').write_text('synthetic-secret')
        self.env = dict(os.environ, HOME=str(self.home), WAYLAND_DISPLAY='wayland-0',
                        DBUS_SESSION_BUS_ADDRESS='', XDG_RUNTIME_DIR='/nonexistent')

    def sandbox(self, script, *flags):
        # The portal proxy is not needed here and would use the real session bus.
        env = dict(self.env, PATH='/usr/bin:/bin')
        wrapper = Path(os.environ.get('ARKA_BROWSER_WRAPPER_SOURCE', REPO / 'arkaos-firefox'))
        text = wrapper.read_text().replace('[[ -x /usr/bin/xdg-dbus-proxy && -S "$HOST_BUS" ]] || return 0', 'return 0')
        script_path = Path(self.temp.name) / 'wrapper'
        script_path.write_text(text)
        return subprocess.run(['bash', str(script_path), *flags, '--shell', '-c', script], env=env,
                              capture_output=True, text=True, timeout=20)

    def profile(self):
        return PROFILE_REL(self.home)

    def test_the_profile_survives_two_launches_and_is_private(self):
        first = self.sandbox('echo bookmark > ~/.config/mozilla/places.sqlite')
        self.assertEqual(first.returncode, 0, first.stderr)
        second = self.sandbox('cat ~/.config/mozilla/places.sqlite')
        self.assertEqual(second.stdout.strip(), 'bookmark', second.stderr)
        self.assertEqual((self.profile() / 'places.sqlite').read_text().strip(), 'bookmark')
        self.assertEqual(stat.S_IMODE(self.profile().stat().st_mode), 0o700)

    def test_the_rest_of_the_home_stays_hidden(self):
        result = self.sandbox('cat ~/secret.txt; ls -A ~')
        self.assertNotIn('synthetic-secret', result.stdout)
        self.assertEqual(sorted(result.stdout.split()), ['.cache', '.config', 'Downloads'])
        cache = self.sandbox('ls -A ~/.cache')
        self.assertEqual(cache.stdout.split(), ['mozilla'])

    def test_the_display_node_cannot_be_opened(self):
        result = self.sandbox('for n in /dev/dri/card*; do [ -e "$n" ] || continue; (exec 3<"$n") 2>/dev/null && echo "opened $n"; done; true')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '')

    def test_forget_keeps_nothing_even_in_the_cache(self):
        result = self.sandbox('mkdir -p ~/.config/mozilla ~/.cache/mozilla; echo x > ~/.config/mozilla/places.sqlite; mkdir -p ~/.cache/mozilla; echo x > ~/.cache/mozilla/c; cat ~/.config/mozilla/places.sqlite', '--forget')
        self.assertEqual(result.stdout.strip(), 'x', result.stderr)
        self.assertEqual(sorted(p.name for p in self.home.iterdir()), ['Downloads', 'secret.txt'])
        self.assertFalse(self.profile().exists())
        again = self.sandbox('ls -A ~/.config/mozilla ~/.cache 2>&1', '--forget')
        self.assertNotIn('places.sqlite', again.stdout)

    def test_a_profile_link_to_the_home_is_refused_before_anything_runs(self):
        (self.home / '.local' / 'share').mkdir(parents=True)
        self.profile().symlink_to(self.home, target_is_directory=True)
        result = self.sandbox('cat ~/.config/mozilla/secret.txt')
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn('synthetic-secret', result.stdout)


if __name__ == '__main__':
    unittest.main()
