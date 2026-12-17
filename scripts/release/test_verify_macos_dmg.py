"""Synthetic Ratspeak Core DMGs for verify-macos-dmg.sh (macOS only)."""

from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import unittest

VERIFY = Path(__file__).with_name("verify-macos-dmg.sh")
FLOOR = "13.0"


def run(*args):
    return subprocess.run(args, check=True, capture_output=True)


NAMES = {
    "network": ("Ratspeak Core.app", "org.ratspeak.core", "ratspeak-core"),
    "helper": ("Ratspeak Core Host.app", "org.ratspeak.core.host", "ratspeakd"),
    "agents": {
        "network": [
            ("org.ratspeak.core.host", "org.ratspeak.core.host",
             "Contents/Helpers/Ratspeak Core Host.app/Contents/MacOS/ratspeakd"),
            ("org.ratspeak.core.app", "org.ratspeak.core.app", "Contents/MacOS/ratspeak-core"),
        ],
    },
}


def x86_host(stage, apps, binaries):
    shutil.copy(binaries["x86_64"], apps["helper"] / "Contents/MacOS/ratspeakd")


def with_ratspeak(stage, apps, binaries):
    shutil.copytree(apps["network"], stage / "Ratspeak.app", symlinks=True)


def other_network(stage, apps, binaries):
    plist = apps["network"] / "Contents/Info.plist"
    info = plistlib.loads(plist.read_bytes())
    info["CFBundleIdentifier"] = "org.ratspeak.core.other"
    plist.write_bytes(plistlib.dumps(info))


def other_login_job(stage, apps, binaries):
    agent = apps["network"] / "Contents/Library/LaunchAgents/org.ratspeak.core.app.plist"
    agent.write_bytes(plistlib.dumps({"Label": "org.ratspeak.core.other.app",
                                      "BundleProgram": "Contents/MacOS/ratspeak-core"}))


def without_helper(stage, apps, binaries):
    shutil.rmtree(apps["helper"])


def agent_elsewhere(stage, apps, binaries):
    agent = apps["network"] / "Contents/Library/LaunchAgents/org.ratspeak.core.host.plist"
    agent.write_bytes(plistlib.dumps({
        "Label": "org.ratspeak.core.host",
        "BundleProgram": "Contents/Helpers/Ratspeak Core Other Host.app/Contents/MacOS/ratspeakd",
    }))


def without_layout(stage, apps, binaries):
    (stage / ".DS_Store").unlink()


def without_link(stage, apps, binaries):
    (stage / "Applications").unlink()


def without_volume_icon(stage, apps, binaries):
    (stage / ".VolumeIcon.icns").unlink()


def old_floor(stage, apps, binaries):
    plist = apps["network"] / "Contents/Info.plist"
    info = plistlib.loads(plist.read_bytes())
    info["LSMinimumSystemVersion"] = "10.13"
    plist.write_bytes(plistlib.dumps(info))


def newer_host(stage, apps, binaries):
    shutil.copy(binaries["arm64-newer"], apps["helper"] / "Contents/MacOS/ratspeakd")


def foreign_link(stage, apps, binaries):
    shutil.copy(binaries["arm64-linked"], apps["network"] / "Contents/MacOS/ratspeak-core")


SCENARIOS = {
    "stable": {},
    "x86_64": {"arch": "x86_64"},
    "x86_host": {"mutate": x86_host},
    "with_ratspeak": {"mutate": with_ratspeak},
    "other_network": {"mutate": other_network},
    "other_login_job": {"mutate": other_login_job},
    "without_helper": {"mutate": without_helper},
    "agent_elsewhere": {"mutate": agent_elsewhere},
    "unhardened_network": {"unhardened": ("network",)},
    "unhardened_helper": {"unhardened": ("helper",)},
    "without_layout": {"mutate": without_layout},
    "without_link": {"mutate": without_link},
    "without_volume_icon": {"mutate": without_volume_icon},
    "old_floor": {"mutate": old_floor},
    "newer_host": {"mutate": newer_host},
    "foreign_link": {"mutate": foreign_link},
}


@unittest.skipUnless(sys.platform == "darwin", "hdiutil, codesign and lipo are macOS tools")
class VerifyMacosDmg(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.root = Path(cls.tmp.name)
        source = cls.root / "main.c"
        source.write_text("int main(void) { return 0; }\n")
        cls.binaries = {}
        for arch in ("arm64", "x86_64"):
            cls.binaries[arch] = cls.root / f"exe-{arch}"
            run("clang", "-arch", arch, f"-mmacosx-version-min={FLOOR}", "-o",
                str(cls.binaries[arch]), str(source))
        cls.binaries["arm64-newer"] = cls.root / "exe-arm64-newer"
        run("clang", "-arch", "arm64", "-mmacosx-version-min=14.0", "-o",
            str(cls.binaries["arm64-newer"]), str(source))
        # A library outside the system, as a Homebrew one would be.
        library = cls.root / "libforeign.dylib"
        (cls.root / "foreign.c").write_text("int foreign(void) { return 0; }\n")
        run("clang", "-arch", "arm64", f"-mmacosx-version-min={FLOOR}", "-dynamiclib",
            "-install_name", str(library), "-o", str(library), str(cls.root / "foreign.c"))
        cls.binaries["arm64-linked"] = cls.root / "exe-arm64-linked"
        run("clang", "-arch", "arm64", f"-mmacosx-version-min={FLOOR}", "-o",
            str(cls.binaries["arm64-linked"]), str(source), str(library))
        stages = {name: cls.stage(name, **options) for name, options in SCENARIOS.items()}
        # hdiutil takes seconds per image, mostly waiting, so build them together.
        with ThreadPoolExecutor(max_workers=8) as pool:
            images = {name: pool.submit(cls.dmg, name, stage) for name, stage in stages.items()}
            cls.images = {name: image.result() for name, image in images.items()}

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    @classmethod
    def bundle(cls, path, identifier, executable, arch):
        (path / "Contents/MacOS").mkdir(parents=True)
        with open(path / "Contents/Info.plist", "wb") as plist:
            plistlib.dump({
                "CFBundleIdentifier": identifier,
                "CFBundleExecutable": executable,
                "CFBundlePackageType": "APPL",
                "LSMinimumSystemVersion": FLOOR,
            }, plist)
        shutil.copy(cls.binaries[arch], path / "Contents/MacOS" / executable)

    @classmethod
    def stage(cls, scenario, arch="arm64", mutate=None, unhardened=()):
        names = NAMES
        stage = cls.root / "stages" / scenario
        apps = {"network": stage / names["network"][0]}
        apps["helper"] = apps["network"] / "Contents/Helpers" / names["helper"][0]
        for role in ("network", "helper"):
            _, identifier, executable = names[role]
            cls.bundle(apps[role], identifier, executable, arch)
        for role, agents in names["agents"].items():
            folder = apps[role] / "Contents/Library/LaunchAgents"
            folder.mkdir(parents=True)
            for name, label, program in agents:
                with open(folder / f"{name}.plist", "wb") as plist:
                    plistlib.dump({"Label": label, "BundleProgram": program}, plist)
        os.symlink("/Applications", stage / "Applications")
        (stage / ".background").mkdir()
        (stage / ".background/dmg-background.tiff").write_bytes(b"MM\x00*")
        (stage / ".DS_Store").write_bytes(b"\x00\x00\x00\x01Bud1 backgroundImageAlias dmg-background.tiff\x00")
        (stage / ".VolumeIcon.icns").write_bytes(b"icns")
        if mutate:
            mutate(stage, apps, cls.binaries)
        # Nested code first: signing the network app seals its helper as found.
        for role in ("helper", "network"):
            if apps[role].exists():
                sign = ["codesign", "--force", "--sign", "-"]
                if role not in unhardened:
                    sign += ["--options", "runtime"]
                run(*sign, str(apps[role]))
        return stage

    @classmethod
    def dmg(cls, scenario, stage):
        image = cls.root / "images" / f"{scenario}.dmg"
        image.parent.mkdir(exist_ok=True)
        run("hdiutil", "create", "-quiet", "-srcfolder", str(stage), "-volname", "Ratspeak",
            "-fs", "HFS+", "-format", "UDZO", "-ov", str(image))
        return image

    def verify(self, scenario, arch="arm64", *flags):
        return subprocess.run(["bash", str(VERIFY), *flags, str(self.images[scenario]), arch],
                              capture_output=True, text=True)

    def assert_passes(self, scenario, arch="arm64", *flags):
        result = self.verify(scenario, arch, *flags)
        self.assertEqual(result.returncode, 0, result.stderr)

    def assert_fails(self, scenario, message, arch="arm64", *flags):
        result = self.verify(scenario, arch, *flags)
        self.assertNotEqual(result.returncode, 0, f"the verifier accepted {scenario}")
        self.assertIn(message, result.stderr)

    def test_ratspeak_core_passes(self):
        self.assert_passes("stable")

    def test_each_architecture_is_checked(self):
        self.assert_passes("x86_64", "x86_64")
        self.assert_fails("stable", "expected x86_64, got arm64", "x86_64")
        self.assert_fails("x86_host", "Unexpected architecture for Ratspeak Core Host.app")

    def test_ratspeak_core_and_only_it(self):
        self.assert_fails("with_ratspeak", "Expected exactly Ratspeak Core.app")

    def test_each_bundle_and_login_job_has_its_own_identifier(self):
        self.assert_fails("other_network", "expected org.ratspeak.core")
        self.assert_fails("other_login_job", "expected org.ratspeak.core.app")

    def test_the_helper_and_its_launch_agent(self):
        self.assert_fails("without_helper", "Missing Ratspeak Core Host.app")
        self.assert_fails("agent_elsewhere", "which Ratspeak Core.app lacks")

    def test_every_bundle_is_hardened(self):
        self.assert_fails("unhardened_network",
                          "Ratspeak Core.app is not signed with the hardened runtime")
        self.assert_fails("unhardened_helper",
                          "Ratspeak Core Host.app is not signed with the hardened runtime")

    def test_every_bundle_is_built_for_the_macos_floor(self):
        self.assert_fails("old_floor",
                          "Ratspeak Core.app declares LSMinimumSystemVersion 10.13, expected 13.0")
        self.assert_fails("newer_host",
                          "Ratspeak Core Host.app's executable targets macOS 14.0")

    def test_only_system_libraries_are_linked(self):
        self.assert_fails("foreign_link", "Ratspeak Core.app links outside the system")

    def test_a_developer_id_build_refuses_ad_hoc_signatures(self):
        self.assert_fails("stable", "Ratspeak Core.app is signed ad hoc", "arm64", "--developer-id")

    def test_layout_and_applications_link(self):
        self.assert_fails("without_layout", "Missing Finder .DS_Store layout metadata")
        self.assert_passes("without_layout", "arm64", "--no-layout")
        self.assert_fails("without_link", "Missing Applications link")
        self.assert_fails("without_volume_icon", "Missing volume icon")


if __name__ == "__main__":
    unittest.main()
