#!/usr/bin/env python3
"""Exercise routing/migration and release provenance without touching system config or keys."""
import fcntl
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]

# A git hook's GIT_DIR (and friends) would point the fixture repositories' git at this one.
for name in [n for n in os.environ if n.startswith('GIT_')]:
    del os.environ[name]


def executable(path, content):
    path.write_text('#!/bin/bash\nset -eu\n' + content)
    path.chmod(0o755)


class InstallerTests(unittest.TestCase):
    def run_installer(self, arch, earlier=False, with_skill=False, skill_refused=False, omarchy=True, pin_release=False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / 'bin'
            binary.mkdir()
            etc = root / 'etc'
            (etc / 'pacman.d').mkdir(parents=True)
            (etc / 'pacman.conf').write_text('Include = /etc/pacman.d/cloudmail.conf\n[other]\n')
            (etc / 'pacman.d/cloudmail.conf').write_text('old x86 config')
            home = root / 'home'
            hook = home / '.config/omarchy/hooks/pre-refresh-pacman.d'
            hook.mkdir(parents=True)
            (hook / 'cloudmail').write_text('old hook')
            if earlier:
                (home / '.local/bin').mkdir(parents=True)
                (home / '.local/bin/cloudmail').write_text('an earlier build')
                (home / '.local/bin/cmail').symlink_to('cloudmail')
            executable(binary / 'sudo', 'exec "$@"\n')
            executable(binary / 'chown', 'exit 0\n')
            executable(binary / 'install', 'while [[ $# -gt 0 ]]; do case "$1" in -d) shift;; -o|-g) shift 2;; *) mkdir -p "$1"; shift;; esac; done\n')
            executable(binary / 'uname', f'echo {arch}\n')
            executable(binary / 'curl', 'echo "curl $*" >> "$CALL_LOG"; while [[ $1 != -o ]]; do shift; done; echo public-key > "$2"\n')
            executable(binary / 'gpg', "printf 'pub:u:4096:1:A89CA1A6A1E74251:1:::u:::scESC:\\nfpr:::::::::52130299581DAD685226900CA89CA1A6A1E74251:\\n'\n")
            executable(binary / 'getent', f"echo 'root:x:0:0::{home}:/bin/bash'\n")
            for command in ('pacman-key', 'pacman') + (('omarchy-pkg-add',) if omarchy else ()):
                executable(binary / command, 'echo "$(basename "$0") $*" >> "$CALL_LOG"\n')
            # The package's cloudmail, asked for its skill; it may refuse (a skill it did not write).
            executable(binary / 'cloudmail', 'echo "cloudmail $* HOME=$HOME" >> "$CALL_LOG"\n' + ('exit 1\n' if skill_refused else ''))
            source = (ROOT / 'packaging/repo/install.sh').read_text().replace('/etc/', f'{etc}/')
            self.assertIn('/usr/bin/cloudmail skill install', source)
            source = source.replace('/usr/bin/cloudmail', f'{binary}/cloudmail')
            # Existing include must use the same fixture path as the transformed installer.
            (etc / 'pacman.conf').write_text(f'Include = {etc}/pacman.d/cloudmail.conf\n[other]\n')
            script = root / 'install.sh'
            script.write_text(source)
            log = root / 'calls'
            path = f'{binary}:{os.environ["PATH"]}'
            if not omarchy:
                # A system without Omarchy: its command is nowhere on the path, and everything else still is.
                system = root / 'system'
                system.mkdir()
                for folder in os.environ['PATH'].split(os.pathsep):
                    for tool in (Path(folder).iterdir() if Path(folder).is_dir() else ()):
                        if tool.name != 'omarchy-pkg-add' and tool.is_file() and os.access(tool, os.X_OK) and not (system / tool.name).is_symlink():
                            (system / tool.name).symlink_to(tool)
                path = f'{binary}:{system}'
            env = dict(os.environ, PATH=path, CALL_LOG=str(log), USER='root', SUDO_USER='root', HOME=str(root / 'elsewhere'))
            env.pop('CLOUDMAIL_RELEASES_URL', None)
            args = []
            if with_skill:
                args.append('--with-skill')
            if pin_release:
                args.append('--pin-release')
            result = subprocess.run(['bash', str(script), *args], env=env, capture_output=True, text=True)
            if arch not in ('x86_64', 'aarch64'):
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(log.exists())
                self.assertTrue((etc / 'pacman.d/cloudmail.conf').exists())
                return
            self.assertEqual(result.returncode, 0, result.stderr)
            repo = 'cloudmail-aarch64' if arch == 'aarch64' else 'cloudmail'
            release_tag = re.search(r'^RELEASE_TAG=(v[0-9.]+)$', source, re.M).group(1)
            repo_conf = (etc / f'pacman.d/{repo}.conf').read_text()
            self.assertIn(f'[{repo}]', repo_conf)
            expected_server = (
                f'https://github.com/ferdousbhai/cloud-mail/releases/download/{release_tag}'
                if pin_release else
                'https://github.com/ferdousbhai/cloud-mail/releases/latest/download'
            )
            self.assertIn(f'Server = {expected_server}\n', repo_conf)
            calls = log.read_text()
            self.assertIn(f'releases/download/{release_tag}/{repo}-signing-key.asc', calls)
            if omarchy:
                # Omarchy's command adds what is missing; pacman then brings a Cloudmail that was already
                # installed up to the repository's version, with no question asked.
                self.assertIn('omarchy-pkg-add cloudmail npm\n', calls)
                self.assertIn('pacman -S --needed --noconfirm cloudmail npm\n', calls)
                self.assertLess(calls.index('omarchy-pkg-add'), calls.index('pacman -S --needed'))
            else:
                self.assertIn('pacman -Syu --needed --noconfirm cloudmail npm\n', calls)
                self.assertNotIn('pacman -S --needed', calls)
            # The agent skill is opt-in (--with-skill), installed after the package for the desktop user.
            if with_skill:
                self.assertIn(f'cloudmail skill install HOME={home}\n', calls)
                self.assertLess(calls.index('--needed --noconfirm'), calls.index('cloudmail skill install'))
                self.assertEqual('Coding agents have the cloudmail skill (take it out with: cloudmail skill remove)\n' in result.stdout, not skill_refused)
                self.assertEqual('The agent skill was not installed. To see why: cloudmail skill install\n' in result.stdout, skill_refused)
            else:
                self.assertNotIn('cloudmail skill install', calls)
                self.assertIn('Optional coding-agent skill: cloudmail skill install\n', result.stdout)
            self.assertTrue((hook / repo).exists())
            if earlier:
                self.assertIn(f"rm {home}/.local/bin/cloudmail {home}/.local/bin/cmail\n", result.stdout)
                self.assertTrue((home / '.local/bin/cloudmail').exists())
            else:
                self.assertNotIn('earlier Cloudmail', result.stdout)
            if arch == 'aarch64':
                self.assertFalse((hook / 'cloudmail').exists())
                self.assertFalse((etc / 'pacman.d/cloudmail.conf').exists())
                self.assertNotIn(f'Include = {etc}/pacman.d/cloudmail.conf\n', (etc / 'pacman.conf').read_text())

    def test_x86(self): self.run_installer('x86_64')
    def test_arm_migration(self): self.run_installer('aarch64')
    def test_unsupported(self): self.run_installer('riscv64')
    def test_earlier_install_is_named_not_removed(self): self.run_installer('x86_64', earlier=True)
    def test_without_omarchy_one_transaction_upgrades_and_installs(self): self.run_installer('x86_64', omarchy=False)
    def test_pin_release_keeps_tagged_server(self): self.run_installer('x86_64', pin_release=True)
    def test_with_skill_installs_agent_skill(self):
        self.run_installer('x86_64', with_skill=True)
        self.run_installer('aarch64', with_skill=True)

    def test_a_skill_cloudmail_will_not_replace_is_said_and_stops_nothing(self):
        self.run_installer('x86_64', with_skill=True, skill_refused=True)
        self.run_installer('aarch64', with_skill=True, skill_refused=True)

    def test_nothing_in_the_installer_pipes_a_download_into_a_shell(self):
        for script in ('packaging/repo/install.sh', 'install.sh'):
            for number, line in enumerate((ROOT / script).read_text().splitlines(), 1):
                self.assertNotRegex(line, r'(curl|wget)\b.*\|\s*(sudo\s+)?(ba|z)?sh\b', f'{script}:{number}')


class VerificationTests(unittest.TestCase):
    def test_exact_release_and_native_arm_image(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            executable(root / 'uname', 'echo aarch64\n')
            executable(root / 'docker', 'printf "%s\\n" "$@" > "$CALL_LOG"\n')
            installer = (ROOT / 'packaging/repo/install.sh').read_bytes()
            published = root / 'published'
            published.write_bytes(installer)
            executable(root / 'curl', 'printf "%s\\n" "$@" > "$CURL_LOG"\ncat "$PUBLISHED"\nexit "${CURL_STATUS:-0}"\n')
            log = root / 'args'
            env = dict(os.environ, PATH=f'{root}:{os.environ["PATH"]}', CALL_LOG=str(log), ARM_BUILD_IMAGE='test-arm:latest',
                       CURL_LOG=str(root / 'curl-args'), PUBLISHED=str(published))
            # From anywhere: the installer compared and mounted is the one beside the script.
            subprocess.run(['bash', str(ROOT / 'bin/verify-release'), '0.4.2', 'aarch64'], env=env, check=True, cwd=root)
            self.assertIn('https://github.com/ferdousbhai/cloud-mail/releases/download/v0.4.2/install.sh\n',
                          (root / 'curl-args').read_text())
            args = log.read_text()
            # The installer that runs is the checkout's, mounted read-only: nothing in the container downloads one.
            self.assertIn(f'-v\n{ROOT}/packaging/repo/install.sh:/source/packaging/repo/install.sh:ro\n', args)
            self.assertIn('\n    bash /source/packaging/repo/install.sh\n', args)
            self.assertNotRegex(args, r'(curl|wget) --')
            self.assertIn('CLOUDMAIL_RELEASES_URL=https://github.com/ferdousbhai/cloud-mail/releases/download/v0.4.2', args)
            self.assertNotIn('releases/latest', args)
            self.assertIn('test-arm:latest', args)
            self.assertIn('linux/arm64', args)
            log.unlink()
            # A published installer that is not this checkout's, or one that did not arrive whole, and nothing runs.
            published.write_bytes(installer + b'\n')
            result = subprocess.run(['bash', str(ROOT / 'bin/verify-release'), '0.4.2', 'aarch64'], env=env, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('packaging/repo/install.sh', result.stdout + result.stderr)
            self.assertFalse(log.exists())
            published.write_bytes(installer)
            result = subprocess.run(['bash', str(ROOT / 'bin/verify-release'), '0.4.2', 'aarch64'], env=dict(env, CURL_STATUS='22'), capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(log.exists())
            result = subprocess.run(['bash', str(ROOT / 'bin/verify-release'), '0.4.2', 'x86_64'], env=env, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(log.exists())


class ArmImageTests(unittest.TestCase):
    """bin/arch-arm-image: Arch Linux ARM's root filesystem is imported only when the key this repository pins signed it."""
    SCRIPT = ROOT / 'bin/arch-arm-image'

    def gpg(self, home, *args, **kwargs):
        return subprocess.run(['gpg', '--homedir', str(home), '--batch', *args], check=True, capture_output=True, **kwargs)

    def test_the_pinned_key_is_arch_linux_arm_s_and_the_only_way_in(self):
        with tempfile.TemporaryDirectory() as home:
            keys = self.gpg(home, '--with-colons', '--show-keys', str(ROOT / 'packaging/archlinuxarm.asc'), text=True).stdout
        self.assertIn('Arch Linux ARM Build System <builder@archlinuxarm.org>', keys)
        primary = next(line.split(':')[9] for line in keys.splitlines() if line.startswith('fpr:'))
        self.assertEqual(primary, re.search(r'^fingerprint=(\w+)$', self.SCRIPT.read_text(), re.M).group(1))
        # The workflows that build and verify the ARM package make its image so, and import nothing themselves.
        for workflow in ('packages.yml', 'verify-release.yml'):
            text = (ROOT / '.github/workflows' / workflow).read_text()
            self.assertIn('run: bin/arch-arm-image cloudmail-archlinuxarm:ci', text)
            self.assertNotIn('docker import', text)

    def test_only_a_root_filesystem_that_key_signed_is_imported(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            homes = {name: root / name for name in ('pinned', 'other')}
            try:
                for name, home in homes.items():
                    home.mkdir(mode=0o700)
                    self.gpg(home, '--passphrase', '', '--quick-gen-key', f'{name} <{name}@example.org>', 'ed25519', 'sign', 'never')
                fingerprint = next(line.split(':')[9] for line in self.gpg(homes['pinned'], '--with-colons', '--list-keys', text=True).stdout.splitlines()
                                   if line.startswith('fpr:'))
                # A checkout whose pinned key is the test's own.
                checkout = root / 'checkout'
                (checkout / 'bin').mkdir(parents=True)
                (checkout / 'packaging').mkdir()
                script = re.sub(r'^fingerprint=\w+$', f'fingerprint={fingerprint}', self.SCRIPT.read_text(), flags=re.M)
                executable(checkout / 'bin/arch-arm-image', script.split('\n', 1)[1])
                (checkout / 'packaging/archlinuxarm.asc').write_bytes(self.gpg(homes['pinned'], '--armor', '--export').stdout)
                # The mirror: what curl is asked for, by file name; docker says what it was asked to import.
                mirror = root / 'mirror'
                mirror.mkdir()
                tarball = mirror / 'ArchLinuxARM-aarch64-latest.tar.gz'
                executable(root / 'curl', 'while [[ $1 != -o ]]; do shift; done\nurl=${!#}\ncp "$MIRROR/${url##*/}" "$2" 2>/dev/null || exit 22\n')
                executable(root / 'docker', 'printf "%s\\n" "$@" > "$CALL_LOG"\n')
                log = root / 'docker-args'
                env = dict(os.environ, PATH=f'{root}:{os.environ["PATH"]}', MIRROR=str(mirror), CALL_LOG=str(log))

                def publish(signer, tamper=False):
                    tarball.write_bytes(b'root filesystem')
                    signature = mirror / f'{tarball.name}.sig'
                    signature.unlink(missing_ok=True)
                    if signer:
                        self.gpg(homes[signer], '--pinentry-mode', 'loopback', '--passphrase', '', '--detach-sign', '-o', str(signature), str(tarball))
                    if tamper:
                        tarball.write_bytes(b'root filesystem, changed')
                    log.unlink(missing_ok=True)
                    return subprocess.run(['bash', str(checkout / 'bin/arch-arm-image'), 'test-arm:ci'], env=env, cwd=root, capture_output=True, text=True)

                done = publish('pinned')
                self.assertEqual(done.returncode, 0, done.stderr)
                args = log.read_text().splitlines()
                self.assertEqual((args[0], args[-1]), ('import', 'test-arm:ci'))
                for refused in (publish('pinned', tamper=True), publish('other'), publish(None)):
                    self.assertNotEqual(refused.returncode, 0)
                    self.assertFalse(log.exists(), 'nothing imported')
                self.assertIn('not importing it', publish('other').stderr)
            finally:
                for home in homes.values():
                    subprocess.run(['gpgconf', '--homedir', str(home), '--kill', 'all'], capture_output=True)


class LauncherTests(unittest.TestCase):
    """`cloudmail-gtk`, the app's command before 0.8, still on PATH: it runs `cloudmail open` with its arguments."""
    LAUNCHER = ROOT / 'crates/cloudmail-gtk/data/cloudmail-gtk'

    def test_it_runs_cloudmail_open_with_the_link(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory)
            launcher = binary / 'cloudmail-gtk'
            launcher.write_text(self.LAUNCHER.read_text())
            launcher.chmod(0o755)
            executable(binary / 'cloudmail', 'printf "%s\\n" "$@" > "$CALL_LOG"\n')
            log = binary / 'args'
            env = dict(os.environ, CALL_LOG=str(log))
            env.pop('CLOUDMAIL_OLD_LAUNCHER', None)
            link = 'mailto:a@example.com?subject=Two%20words&body=x y'
            subprocess.run([str(launcher), link], env=env, check=True)
            self.assertEqual(log.read_text(), f'open\n{link}\n')
            # Found again by `cloudmail open` in place of the app, it stops rather than start itself for ever.
            log.unlink()
            result = subprocess.run([str(launcher)], env=dict(env, CLOUDMAIL_OLD_LAUNCHER='1'), capture_output=True, text=True)
            self.assertEqual(result.returncode, 1)
            self.assertIn("isn't installed", result.stderr)
            self.assertFalse(log.exists())

    def test_the_package_and_the_checkout_install_it(self):
        self.assertTrue(os.access(self.LAUNCHER, os.X_OK))
        line = 'install -Dm755 crates/cloudmail-gtk/data/cloudmail-gtk "$pkgdir/usr/bin/cloudmail-gtk"'
        self.assertIn(line, (ROOT / 'packaging/aur/cloudmail/PKGBUILD').read_text())
        line = 'install -Dm755 crates/cloudmail-gtk/data/cloudmail-gtk "$BIN/cloudmail-gtk"'
        self.assertIn(line, (ROOT / 'install.sh').read_text())


class ReleaseTests(unittest.TestCase):
    def run_release(self, failure=''):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'bin').mkdir()
            (root / 'packaging/repo').mkdir(parents=True)
            (root / 'bin/release').write_text((ROOT / 'bin/release').read_text())
            (root / 'Cargo.toml').write_text('version = "0.4.2"\n')
            (root / 'packaging/repo/install.sh').write_text('installer fixture\n')
            # The install command of the README and the skill names the release whose install.sh it checks.
            pin = '0.4.1' if failure == 'install-pin' else '0.4.2'
            command = f'  curl -fsSLo "$f" https://github.com/ferdousbhai/cloud-mail/releases/download/v{pin}/install.sh &&\n'
            (root / 'skills/cloudmail').mkdir(parents=True)
            for page in ('README.md', 'skills/cloudmail/SKILL.md'):
                (root / page).write_text(command)
            for args in (['init', '-q'], ['add', '.'], ['-c', 'user.name=Test', '-c', 'user.email=test@example.com', 'commit', '-qm', 'fixture'], ['tag', 'v0.4.2']):
                subprocess.run(['git', *args], cwd=root, check=True)
            commit = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip()
            binary = root / 'mocks'
            binary.mkdir()
            log = root / 'calls'
            executable(binary / 'gh', '''
echo "gh $*" >> "$CALL_LOG"
case "$1 $2" in
  'api '*/artifacts) [[ "$*" == *cloudmail-aarch64* ]] && echo 2 || echo 1 ;;
  'api '*) echo "$COMMIT" ;;
  'auth token') echo token ;;
  'attestation verify') [[ $FAILURE != provenance || $3 != *aarch64* ]] ;;
  'run list')
    # The tag's own run of Check, which is always everything, and the packages' run.
    if [[ "$*" == *'--workflow check.yml'* ]]; then
      [[ "$*" == *'--branch v0.4.2'* && $FAILURE != unchecked ]] && echo 456
    else echo 123; fi ;;
  'run watch')
    if [[ $3 == 456 ]]; then [[ $FAILURE != check ]]; else [[ $FAILURE != ci ]]; fi ;;
  'run view')
    if [[ $3 == 456 ]]; then
      branch=v0.4.2
      [[ $FAILURE != branch ]] || branch=main
      printf '%s\\t%s\\tpush\\tsuccess\\tCheck\\n' "$COMMIT" "$branch"
    else printf '%s\\tpush\\tsuccess\\tNative packages\\n' "$COMMIT"; fi ;;
  'release upload') for f in "${@:5}"; do
      sum=$(sha256sum "$f" | cut -d' ' -f1)
      [[ $FAILURE != mixed || $f != ./cloudmail.db ]] || sum=0000
      printf 'sha256:%s  %s\\n' "$sum" "${f#./}" >> "$UPLOADED"
    done ;;
  'release view') if [[ "$*" == *assets* ]]; then cat "$UPLOADED"; else echo true; fi ;;
esac
''')
            # The artifact API redirects to a download; artifact 1 is x86_64's, 2 aarch64's.
            executable(binary / 'curl', '''
url=${!#}
if [[ "$*" == *redirect_url* ]]; then id=${url%/zip}; echo "https://download.example/${id##*/}"; exit; fi
while [[ $1 != -o ]]; do shift; done; zip=$2
arch=x86_64
[[ ${url##*/} != 2 ]] || arch=aarch64
dest=$(mktemp -d); mkdir "$dest/meta"
provenance=$COMMIT
[[ $FAILURE != source || $arch != aarch64 ]] || provenance=wrong
echo "$provenance" > "$dest/source-commit.txt"
metadata_arch=$arch
[[ $FAILURE != architecture || $arch != aarch64 ]] || metadata_arch=x86_64
printf 'pkgname = cloudmail\\npkgver = 0.4.2-1\\narch = %s\\n' "$metadata_arch" > "$dest/meta/.PKGINFO"
tar -C "$dest/meta" -czf "$dest/cloudmail-0.4.2-1-$arch.pkg.tar.zst" .PKGINFO
rm -r "$dest/meta"
(cd "$dest" && python3 -c 'import sys, zipfile; z = zipfile.ZipFile(sys.argv[1], "w"); [z.write(f) for f in sys.argv[2:]]' "$zip" *)
''')
            executable(binary / 'bsdtar', 'exec tar "$@"\n')
            executable(binary / 'sleep', 'exit 0\n')
            executable(binary / 'gpg', '''
echo "gpg $*" >> "$CALL_LOG"
if [[ "$*" == *--detach-sign* ]]; then
  [[ $FAILURE != signing ]] || exit 1
  touch "${!#}.sig"
elif [[ "$*" == *--export* ]]; then echo public-key; fi
''')
            executable(binary / 'repo-add', '''
repo=${@: -2:1}
repo=${repo%.db.tar.gz}
for suffix in db.tar.gz db.tar.gz.sig files.tar.gz files.tar.gz.sig; do echo database > "$repo.$suffix"; done
for suffix in db db.sig files files.sig; do
  target=${suffix/.sig/}.tar.gz
  [[ $suffix != *.sig ]] || target+=.sig
  ln -s "$repo.$target" "$repo.$suffix"
done
''')
            env = dict(os.environ, PATH=f'{binary}:{os.environ["PATH"]}', CALL_LOG=str(log), COMMIT=commit, FAILURE=failure, UPLOADED=str(root / 'uploaded'))
            if failure == 'locked':
                # Another run holds the lock for as long as this one tries.
                (root / 'target').mkdir()
                with open(root / 'target/release.lock', 'w') as held:
                    fcntl.flock(held, fcntl.LOCK_EX)
                    result = subprocess.run(['bash', 'bin/release', '0.4.2'], cwd=root, env=env, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('Another bin/release is running', result.stderr)
                self.assertFalse(log.exists())
                return
            result = subprocess.run(['bash', 'bin/release', '0.4.2'], cwd=root, env=env, capture_output=True, text=True)
            calls = log.read_text() if log.exists() else ''
            if failure:
                self.assertNotEqual(result.returncode, 0)
                if failure == 'mixed':
                    self.assertIn('gh release upload', calls)
                    self.assertIn('cloudmail.db on the v0.4.2 release is not the one signed here', result.stderr)
                else:
                    self.assertNotIn('gh release upload', calls)
                self.assertNotIn('gh release edit', calls)
                if failure == 'install-pin':
                    self.assertIn('README.md installs from v0.4.1', result.stderr)
                    self.assertFalse(log.exists())
                if failure in ('source', 'architecture', 'ci', 'unchecked', 'check', 'branch', 'provenance'):
                    self.assertNotIn('--detach-sign', calls)
                if failure == 'provenance':
                    self.assertIn('cloudmail-aarch64 has no attested provenance', result.stderr)
                if failure in ('unchecked', 'check', 'branch'):
                    # Refused before the packages are so much as looked for.
                    self.assertNotIn('--workflow packages.yml', calls)
            else:
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                assets = next(root.glob('target/release-repo-*/assets'))
                for repo in ('cloudmail', 'cloudmail-aarch64'):
                    self.assertTrue((assets / f'{repo}.db').is_file())
                    self.assertFalse((assets / f'{repo}.db').is_symlink())
                    self.assertTrue((assets / f'{repo}-signing-key.asc').exists())
                self.assertIn('gh release edit v0.4.2', calls)
                # Each package was signed only once GitHub's attestation tied it to the packages workflow, the tag
                # and its commit.
                for arch in ('x86_64', 'aarch64'):
                    self.assertRegex(calls, rf'gh attestation verify \S+/cloudmail-0\.4\.2-1-{arch}\.pkg\.tar\.zst --repo ferdousbhai/cloud-mail '
                                     rf'--signer-workflow ferdousbhai/cloud-mail/\.github/workflows/packages\.yml --source-ref refs/tags/v0\.4\.2 '
                                     rf'--source-digest {commit} --deny-self-hosted-runners\n')
                self.assertLess(calls.index('gh attestation verify'), calls.index('--detach-sign'))
                self.assertEqual((assets / 'install.sh').read_text(), 'installer fixture\n')

    def test_success(self): self.run_release()
    def test_install_command_of_another_release_s_installer_is_refused(self): self.run_release('install-pin')
    def test_wrong_source(self): self.run_release('source')
    def test_wrong_architecture(self): self.run_release('architecture')
    # Signed only with GitHub's attestation that the packages workflow built these bytes for the tag's commit.
    def test_unattested_package_is_not_signed(self): self.run_release('provenance')
    def test_ci_failure(self): self.run_release('ci')
    # A release needs the tag's own run of Check, which is always everything, to have passed.
    def test_no_full_check(self): self.run_release('unchecked')
    def test_full_check_failure(self): self.run_release('check')
    def test_a_branch_check_is_not_the_tags(self): self.run_release('branch')
    def test_signing_failure(self): self.run_release('signing')
    def test_mixed_upload_is_not_published(self): self.run_release('mixed')
    def test_one_release_at_a_time(self): self.run_release('locked')


if __name__ == '__main__':
    unittest.main()
