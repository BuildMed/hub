"""Build and run the NSIS installer tests (Windows only, no elevation): the
install-folder checks, the machine-wide folders, and starting the hub as the
desktop user.

Usage: python run_tests.py [--elevated [--run-as-user-only]] [path to makensis.exe]
--elevated runs the machine-wide folder and run-as-user tests, from an
elevated prompt; with --run-as-user-only (CI), only the run-as-user tests.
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


def run_finish_page(makensis: Path) -> int:
    """The finish page when the hub can't be started: drives a one-page MUI2
    setup through window messages only (WM_COMMAND to the dialog, WM_GETTEXT,
    IsWindowVisible), never the mouse, the keyboard or a screen capture, so it
    can't touch another window."""
    import ctypes
    from ctypes import wintypes

    user32 = ctypes.WinDLL("user32", use_last_error=True)
    user32.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    user32.SendMessageW.restype = ctypes.c_ssize_t
    user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    enum_proc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    WM_COMMAND, WM_GETTEXT, WM_GETTEXTLENGTH, IDOK = 0x0111, 0x000D, 0x000E, 1

    def text(hwnd) -> str:
        n = user32.SendMessageW(hwnd, WM_GETTEXTLENGTH, 0, 0)
        buf = ctypes.create_unicode_buffer(n + 1)
        user32.SendMessageW(hwnd, WM_GETTEXT, n + 1, ctypes.cast(buf, ctypes.c_void_p).value)
        return buf.value

    def dialog(pid: int):
        found = []

        def each(hwnd, _):
            owner = wintypes.DWORD()
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
            if owner.value == pid and user32.IsWindowVisible(hwnd):
                found.append(hwnd)
            return True

        user32.EnumWindows(enum_proc(each), 0)
        return found[0] if found else None

    def children(hwnd) -> list[tuple[str, bool]]:
        found = []

        def each(child, _):
            found.append((text(child), bool(user32.IsWindowVisible(child))))
            return True

        user32.EnumChildWindows(hwnd, enum_proc(each), 0)
        return found

    def press_finish(hwnd):
        # Finish is IDOK; the same message a click on it sends.
        user32.PostMessageW(hwnd, WM_COMMAND, IDOK, 0)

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
            hwnd = None
            for _ in range(100):
                hwnd = dialog(proc.pid)
                if hwnd:
                    break
                time.sleep(0.1)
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


def main() -> int:
    sys.stdout.reconfigure(errors="replace")
    args = sys.argv[1:]
    elevated = "--elevated" in args
    run_as_user_only = "--run-as-user-only" in args
    args = [a for a in args if a not in ("--elevated", "--run-as-user-only")]
    makensis = Path(args[0]) if args else Path(os.environ["LOCALAPPDATA"]) / "tauri" / "NSIS" / "makensis.exe"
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
    return failures


if __name__ == "__main__":
    sys.exit(main())
