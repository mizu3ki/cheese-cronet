"""Compile against the flags of the pinned Chromium build, without editing GN files."""
import os
from pathlib import Path
import shlex
import subprocess
import sys


def windows_args(command):
    import ctypes
    from ctypes import wintypes

    parse = ctypes.windll.shell32.CommandLineToArgvW
    parse.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_int)]
    parse.restype = ctypes.POINTER(wintypes.LPWSTR)
    count = ctypes.c_int()
    argv = parse(command, ctypes.byref(count))
    if not argv:
        raise ctypes.WinError()
    try:
        return argv[:count.value]
    finally:
        ctypes.windll.kernel32.LocalFree(ctypes.cast(argv, ctypes.c_void_p))


def build(src, out, dest, windows):
    native = Path(__file__).resolve().parent
    obj = "obj/net/third_party/quiche/quiche/quic_versions." + ("obj" if windows else "o")
    commands = subprocess.check_output(["ninja", "-t", "commands", obj], cwd=out, text=True)
    command = commands.splitlines()[-1]
    # Chromium uses clang-cl with quoted SDK directories and escaped defines.
    # Keep the environment wrapper from the original Windows command.
    args = windows_args(command) if windows else shlex.split(command)
    if not any(x.replace("\\", "/").endswith("/quic_versions.cc") for x in args):
        raise RuntimeError("unexpected Chromium compilation command")
    flags = []
    it = iter(args)
    for arg in it:
        if arg in ("-MF", "-o", "/Fo"):
            next(it)
        elif (arg not in ("-c", "/c", "-DIS_QUICHE_IMPL", "/DIS_QUICHE_IMPL", "-MD", "/showIncludes")
              and not arg.startswith(("/Fo", "-Fo")) and not arg.endswith("quic_versions.cc")):
            flags.append(arg)
    suffix = ".obj" if windows else ".o"
    target = out / ("cheese_quic" + suffix)
    args = [*flags, "-c", os.path.relpath(native / "quic.cc", out)]
    args.extend(["/Fo" + str(target)] if windows else ["-o", str(target)])
    subprocess.run(args, cwd=out, check=True)
    library = dest / ("cheese_quic.lib" if windows else "libcheese_quic.a")
    ar = src / "third_party/llvm-build/Release+Asserts/bin" / ("lld-link.exe" if windows else "llvm-ar")
    if windows:
        subprocess.run([ar, "/lib", "/OUT:" + str(library), target], check=True)
    else:
        subprocess.run([ar, "rcs", library, target], check=True)


if __name__ == "__main__":
    build(*(Path(p).resolve() for p in sys.argv[1:4]), sys.argv[4] == "win")
