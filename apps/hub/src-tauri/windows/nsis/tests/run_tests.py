"""Build and run the NSIS installer tests (Windows only, no elevation): the
install-folder checks, the machine-wide folders, starting the hub as the
desktop user, and the tester licence page.

Usage: python run_tests.py [--elevated [--run-as-user-only] | --eula-only] [path to makensis.exe]
--elevated runs the machine-wide folder and run-as-user tests, from an
elevated prompt; with --run-as-user-only (CI), only the run-as-user tests.
--eula-only (CI) runs only the tester licence page tests.
Defaults to the NSIS that tauri-cli downloads (%LOCALAPPDATA%\\tauri\\NSIS).
"""

import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent


def run(makensis: Path, defines: list[str]) -> int:
    with tempfile.TemporaryDirectory() as out:
        exe = Path(out) / "install-dir-tests.exe"
        args = [str(makensis), "-V2", f"-DOUTFILE={exe}", *(f"-D{d}" for d in defines)]
        subprocess.run([*args, str(HERE / "install-dir.nsi")], check=True)
        results_file = Path(out) / "install-dir-results.txt"
        failures = 0
        # Started with no /D=, then with the /D= values NSIS rewrites before
        # .onInit: BuildMedRawCmdLineDir must still see them as typed.
        long_args = "/ARGS " + "x" * 1100
        cases = [
            ("", "", "rawcmd <> present=0"),
            # NSIS itself turns this into "FooBar": the raw value must not be.
            ("", r"C:\Program Files\Foo?Bar", r"rawcmd <C:\Program Files\Foo?Bar> present=1 instdir <C:\Program Files\FooBar>"),
            ("", r"relative\BuildMed Hub", r"rawcmd <relative\BuildMed Hub> present=1"),
            ("", r"C:\Program Files\Foo.", r"rawcmd <C:\Program Files\Foo.> present=1"),
            ("", "<empty>", "rawcmd <> present=1"),
            ('/ARGS "test /D=example"', r"C:\Program Files\Custom", r"rawcmd <C:\Program Files\Custom> present=1"),
            (long_args, r"C:\Program Files\Custom", "rawcmd TOOLONG"),
            ('/ARGS "foo \\" hi"', r"C:\Program Files\Foo?Bar", r"rawcmd <C:\Program Files\Foo?Bar> present=1 instdir <C:\Program Files\FooBar>"),
            ('/ARGS "foo \\" hi"', "<empty>", "rawcmd <> present=1"),
        ]
        for extra, raw, expected in cases:
            # /D= must come last and unquoted, as NSIS requires.
            command = subprocess.list2cmdline([str(exe)])
            if extra:
                command += " " + extra
            if raw == "<empty>":
                command += " /D="
            elif raw:
                command += f" /D={raw}"
            code = subprocess.run(command).returncode
            # NSIS's FileWrite writes the system ANSI code page.
            results = results_file.read_text(encoding="mbcs", errors="replace")
            first = results.splitlines()[0]
            label = f"{extra[:30]} /D={raw}" if (extra or raw) else "(none)"
            if first.startswith(expected):
                print(f"pass  real cmdline  {label}  [{first[:120]}]")
            else:
                failures += 1
                print(f"FAIL  real cmdline  {label}  [{first[:160]}]  expected {expected}")
            if not raw and not extra:
                print(results, end="")
                failures += code
    return failures


def run_machine_folders(makensis: Path, defines: list[str]) -> int:
    with tempfile.TemporaryDirectory() as out:
        exe = Path(out) / "machine-folders-tests.exe"
        args = [str(makensis), "-V2", f"-DOUTFILE={exe}", *(f"-D{d}" for d in defines)]
        subprocess.run([*args, str(HERE / "machine-folders.nsi")], check=True)
        code = subprocess.run([str(exe)]).returncode
        results = (Path(out) / "machine-folders-results.txt").read_text(encoding="mbcs", errors="replace")
        print(results, end="")
        return code if code else sum(line.startswith("FAIL") for line in results.splitlines())


def own_temp_dir() -> Path:
    """A test folder in %TEMP% with %TEMP%'s inherited ACL. tempfile's
    mkdtemp gives a folder only its owner can use (0o700, Python 3.12.4 and
    later), and elevated, its owner is Administrators: the de-elevated hub
    couldn't run or write there."""
    path = Path(tempfile.gettempdir()) / f"buildmed-run-as-user-{os.getpid()}-{time.time_ns()}"
    path.mkdir()
    return path


def run_run_as_user(makensis: Path, defines: list[str]) -> int:
    out = own_temp_dir()
    try:
        probe = out / "admin-probe.exe"
        exe = out / "run-as-user-tests.exe"
        base = [str(makensis), "-V2"]
        subprocess.run([*base, f"-DOUTFILE={probe}", "-DADMIN_PROBE", str(HERE / "run-as-user.nsi")], check=True)
        defines = [*defines, f"ADMIN_PROBE_EXE={probe}"]
        subprocess.run([*base, f"-DOUTFILE={exe}", *(f"-D{d}" for d in defines), str(HERE / "run-as-user.nsi")], check=True)
        code = subprocess.run([str(exe)]).returncode
        results = (out / "run-as-user-results.txt").read_text(encoding="mbcs", errors="replace")
        print(results, end="")
        return code if code else sum(line.startswith("FAIL") for line in results.splitlines())
    finally:
        time.sleep(1)  # the probe may still be closing its file
        shutil.rmtree(out, ignore_errors=True)


class Wizard:
    """An NSIS setup window, driven through window messages only (WM_COMMAND to
    the dialog, WM_GETTEXT, IsWindowVisible), never the mouse, the keyboard or a
    screen capture, so the tests can't touch another window."""

    WM_COMMAND, WM_GETTEXT, WM_GETTEXTLENGTH, IDOK, IDCANCEL = 0x0111, 0x000D, 0x000E, 1, 2

    def __init__(self):
        import ctypes
        from ctypes import wintypes

        self.ctypes, self.wintypes = ctypes, wintypes
        self.user32 = user32 = ctypes.WinDLL("user32", use_last_error=True)
        user32.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
        user32.SendMessageW.restype = ctypes.c_ssize_t
        user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
        self.enum_proc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def text(self, hwnd) -> str:
        n = self.user32.SendMessageW(hwnd, self.WM_GETTEXTLENGTH, 0, 0)
        buf = self.ctypes.create_unicode_buffer(n + 1)
        self.user32.SendMessageW(hwnd, self.WM_GETTEXT, n + 1, self.ctypes.cast(buf, self.ctypes.c_void_p).value)
        return buf.value

    def dialog(self, pid: int):
        found = []

        def each(hwnd, _):
            owner = self.wintypes.DWORD()
            self.user32.GetWindowThreadProcessId(hwnd, self.ctypes.byref(owner))
            if owner.value == pid and self.user32.IsWindowVisible(hwnd):
                found.append(hwnd)
            return True

        self.user32.EnumWindows(self.enum_proc(each), 0)
        return found[0] if found else None

    def wait_dialog(self, proc: subprocess.Popen, tries: int = 100):
        for _ in range(tries):
            hwnd = self.dialog(proc.pid)
            if hwnd or proc.poll() is not None:
                return hwnd
            time.sleep(0.1)
        return None

    def children(self, hwnd) -> list[tuple[str, bool]]:
        found = []

        def each(child, _):
            found.append((self.text(child), bool(self.user32.IsWindowVisible(child))))
            return True

        self.user32.EnumChildWindows(hwnd, self.enum_proc(each), 0)
        return found

    def press(self, hwnd, button: int):
        # The same message a click on the button sends.
        self.user32.PostMessageW(hwnd, self.WM_COMMAND, button, 0)


def run_finish_page(makensis: Path) -> int:
    """The finish page when the hub can't be started (see Wizard)."""
    wizard = Wizard()
    children = wizard.children

    def press_finish(hwnd):
        # Finish is IDOK.
        wizard.press(hwnd, Wizard.IDOK)

    failures = 0

    def check(ok: bool, label: str, detail: str = "") -> None:
        nonlocal failures
        if ok:
            print(f"pass  {label}")
        else:
            failures += 1
            print(f"FAIL  {label}  [{detail}]")

    with tempfile.TemporaryDirectory() as out:
        exe = Path(out) / "run-as-user-finish-tests.exe"
        args = [str(makensis), "-V2", f"-DOUTFILE={exe}"]
        subprocess.run([*args, str(HERE / "run-as-user-finish.nsi")], check=True)
        proc = subprocess.Popen([str(exe)])
        try:
            hwnd = wizard.wait_dialog(proc)
            if not hwnd:
                print("FAIL  the finish page never showed")
                return 1
            time.sleep(0.5)
            run = [visible for name, visible in children(hwnd) if name == "Run BuildMed Hub"]
            check(run == [True], 'the finish page shows "Run BuildMed Hub"', str(run))
            press_finish(hwnd)
            time.sleep(1.5)
            check(proc.poll() is None, "Finish stays on the page when the hub did not start")
            shown = "\n".join(name for name, visible in children(hwnd) if visible)
            check("Start menu" in shown, "the page says to start the hub from the Start menu", shown)
            check("won't start it as administrator" in shown, "the page says setup won't elevate it", shown)
            run = [visible for name, visible in children(hwnd) if name == "Run BuildMed Hub"]
            check(run == [False], '"Run BuildMed Hub" is hidden', str(run))
            press_finish(hwnd)
            try:
                proc.wait(5)
                check(True, "a second Finish closes setup")
            except subprocess.TimeoutExpired:
                check(False, "a second Finish closes setup")
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
    print(f"failures: {failures}")
    return failures


def run_eula_page(makensis: Path) -> int:
    """The tester licence page and its accepted-version marker (#73), under a
    test key in HKCU, driven through window messages (see Wizard)."""
    import winreg

    wizard = Wizard()
    key = rf"Software\BuildMed\HubEulaTest-{os.getpid()}"
    failures = 0

    def check(ok: bool, label: str, detail: str = "") -> None:
        nonlocal failures
        if ok:
            print(f"pass  {label}")
        else:
            failures += 1
            print(f"FAIL  {label}  [{detail}]")

    def marker() -> str | None:
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as k:
                return winreg.QueryValueEx(k, "AcceptedLicence")[0]
        except FileNotFoundError:
            return None

    def set_marker(value: str | None) -> None:
        if value is None:
            try:
                winreg.DeleteKey(winreg.HKEY_CURRENT_USER, key)
            except FileNotFoundError:
                pass
        else:
            with winreg.CreateKey(winreg.HKEY_CURRENT_USER, key) as k:
                winreg.SetValueEx(k, "AcceptedLicence", 0, winreg.REG_SZ, value)

    with tempfile.TemporaryDirectory() as out:
        exe = Path(out) / "tester-eula-tests.exe"
        results = Path(out) / "tester-eula-results.txt"
        args = [str(makensis), "-V2", f"-DOUTFILE={exe}", f"-DEULA_KEY={key}", f"-DRESULTS={results}"]
        subprocess.run([*args, str(HERE / "tester-eula.nsi")], check=True)

        def start(*flags: str) -> subprocess.Popen:
            results.unlink(missing_ok=True)
            return subprocess.Popen([str(exe), *flags])

        def events() -> list[str]:
            return results.read_text(encoding="mbcs").split() if results.exists() else []

        def finish(proc: subprocess.Popen) -> int | None:
            try:
                return proc.wait(10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                return None

        try:
            for label, before in (("no accepted version", None), ("an older accepted version", "tester-0")):
                set_marker(before)
                proc = start()
                hwnd = wizard.wait_dialog(proc)
                time.sleep(0.5)
                shown = wizard.children(hwnd) if hwnd else []
                visible = "\n".join(name for name, seen in shown if seen)
                check("BUILDMED TESTER LICENCE AGREEMENT" in visible and "MICROSOFT CODE" in visible,
                      f"{label}: the page shows the licence text", visible[:200])
                check(("I &accept", True) in shown, f'{label}: the page has an "I accept" button', visible[:200])
                check(marker() == before, f"{label}: nothing is recorded before accepting", str(marker()))
                if hwnd:
                    wizard.press(hwnd, Wizard.IDOK)
                code = finish(proc)
                check(code == 0 and events() == ["shown", "installed"], f"{label}: I accept installs",
                      f"{code} {events()}")
                check(marker() == "tester-1", f"{label}: accepting records tester-1", str(marker()))

            set_marker("tester-1")
            code = finish(start())
            check(code == 0 and events() == ["installed"], "the accepted version skips the page", f"{code} {events()}")

            set_marker("TESTER-1")
            code = finish(start("/S"))
            check(code == 2 and events() == [] and marker() == "TESTER-1",
                  "silent, the version in other case: stops with exit code 2", f"{code} {events()} {marker()}")

            set_marker("tester-1")
            code = finish(start("/S"))
            check(code == 0 and events() == ["installed"], "silent, accepted version: installs", f"{code} {events()}")

            set_marker(None)
            code = finish(start("/S"))
            check(code == 2 and events() == [] and marker() is None,
                  "silent, nothing accepted: stops with exit code 2 and records nothing", f"{code} {events()} {marker()}")

            set_marker("tester-0")
            code = finish(start("/S"))
            check(code == 2 and events() == [] and marker() == "tester-0",
                  "silent, an older version: stops with exit code 2", f"{code} {events()} {marker()}")

            set_marker(None)
            proc = start()
            hwnd = wizard.wait_dialog(proc)
            time.sleep(0.5)
            if hwnd:
                wizard.press(hwnd, Wizard.IDCANCEL)
            code = finish(proc)
            check(code is not None and events() == ["shown"] and marker() is None,
                  "Cancel on the page installs and records nothing", f"{code} {events()} {marker()}")
        finally:
            set_marker(None)
    print(f"failures: {failures}")
    return failures


def main() -> int:
    sys.stdout.reconfigure(errors="replace")
    args = sys.argv[1:]
    elevated = "--elevated" in args
    run_as_user_only = "--run-as-user-only" in args
    eula_only = "--eula-only" in args
    args = [a for a in args if a not in ("--elevated", "--run-as-user-only", "--eula-only")]
    makensis = Path(args[0]) if args else Path(os.environ["LOCALAPPDATA"]) / "tauri" / "NSIS" / "makensis.exe"
    if eula_only:
        # CI's Windows job, unelevated in effect: the licence page and its marker (HKCU test key).
        print("== the tester licence page")
        return run_eula_page(makensis)
    if elevated and run_as_user_only:
        # CI's Windows job: its runner is an administrator, elevated.
        print("== starting the hub as the desktop user, elevated")
        return run_run_as_user(makensis, ["ELEVATED"])
    if elevated:
        # Run from an elevated prompt: setup's own path (Administrators,
        # backup privileges, folders owned by other accounts).
        print("== machine-wide folders, elevated")
        failures = run_machine_folders(makensis, ["ELEVATED"])
        print("== starting the hub as the desktop user, elevated")
        return failures + run_run_as_user(makensis, ["ELEVATED"])
    print("== installer build (Program Files only)")
    failures = run(makensis, [])
    print("== test build (BUILDMED_TEST_ANY_FOLDER)")
    failures += run(makensis, ["BUILDMED_TEST_ANY_FOLDER"])
    print("== machine-wide folders")
    failures += run_machine_folders(makensis, [])
    print("== starting the hub as the desktop user")
    failures += run_run_as_user(makensis, [])
    print("== the finish page when the hub can't be started")
    failures += run_finish_page(makensis)
    print("== the tester licence page")
    failures += run_eula_page(makensis)
    return failures


if __name__ == "__main__":
    sys.exit(main())
