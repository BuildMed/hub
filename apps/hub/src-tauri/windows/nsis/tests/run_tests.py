"""Build and run the NSIS installer tests (Windows only, no elevation): the
install-folder checks and the machine-wide folders.

Usage: python run_tests.py [--elevated] [path to makensis.exe]
--elevated runs only the machine-wide folder tests, from an elevated prompt.
Defaults to the NSIS that tauri-cli downloads (%LOCALAPPDATA%\\tauri\\NSIS).
"""

import os
import subprocess
import sys
import tempfile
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


def main() -> int:
    sys.stdout.reconfigure(errors="replace")
    args = sys.argv[1:]
    elevated = "--elevated" in args
    args = [a for a in args if a != "--elevated"]
    makensis = Path(args[0]) if args else Path(os.environ["LOCALAPPDATA"]) / "tauri" / "NSIS" / "makensis.exe"
    if elevated:
        # Run from an elevated prompt: setup's own path (Administrators,
        # backup privileges, folders owned by other accounts).
        print("== machine-wide folders, elevated")
        return run_machine_folders(makensis, ["ELEVATED"])
    print("== installer build (Program Files only)")
    failures = run(makensis, [])
    print("== test build (BUILDMED_TEST_ANY_FOLDER)")
    failures += run(makensis, ["BUILDMED_TEST_ANY_FOLDER"])
    print("== machine-wide folders")
    failures += run_machine_folders(makensis, [])
    return failures


if __name__ == "__main__":
    sys.exit(main())
