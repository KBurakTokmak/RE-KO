"""Client folder lookup shared by the Python helpers.

Order: REKO_GAME_DIR, then the first line of local-data/client-dir.txt (written by
scripts/Start-ServerWatch.ps1 on first start). No default location is assumed.
"""
import hashlib
import os
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SAVED_FILE = ROOT / "local-data" / "client-dir.txt"
CLIENT_SHA256 = "9513ecdf29e99bfee307fa8dc93ef64bf616d77d475d57fde906107f32169bb0"


def client_dir(required=True):
    """Return the configured client folder, or None / raise when not configured."""
    value = os.environ.get("REKO_GAME_DIR", "").strip()
    if not value and SAVED_FILE.is_file():
        lines = SAVED_FILE.read_text(encoding="utf-8-sig").splitlines()
        value = lines[0].strip() if lines else ""
    if value:
        return Path(value)
    if required:
        raise SystemExit(
            "Client folder is not configured. Set REKO_GAME_DIR or run server_starter.bat "
            "once (it saves the folder to local-data/client-dir.txt)."
        )
    return None


def client_exe(folder=None):
    """Find the client executable: the .exe whose SHA256 matches the supported build,
    else the file named by REKO_CLIENT_EXE. Returns a Path or None."""
    folder = Path(folder) if folder else client_dir()
    configured = os.environ.get("REKO_CLIENT_EXE", "").strip()
    if configured and (folder / configured).is_file():
        return folder / configured
    for candidate in sorted(folder.glob("*.exe")):
        try:
            if hashlib.sha256(candidate.read_bytes()).hexdigest() == CLIENT_SHA256:
                return candidate
        except OSError:
            continue
    return None


def original_name(exe):
    """The OriginalFilename from the executable's version resource (keeps the exact
    case the client was built with), else the file name on disk."""
    try:
        import ctypes
        api = ctypes.windll.version
        size = api.GetFileVersionInfoSizeW(str(exe), None)
        data = ctypes.create_string_buffer(size)
        if size and api.GetFileVersionInfoW(str(exe), 0, size, data):
            pointer, length = ctypes.c_void_p(), ctypes.c_uint()
            if api.VerQueryValueW(data, r"\VarFileInfo\Translation", ctypes.byref(pointer), ctypes.byref(length)) and length.value >= 4:
                language, codepage = ctypes.cast(pointer, ctypes.POINTER(ctypes.c_ushort * 2)).contents
                key = rf"\StringFileInfo\{language:04x}{codepage:04x}\OriginalFilename"
                if api.VerQueryValueW(data, key, ctypes.byref(pointer), ctypes.byref(length)) and length.value:
                    return Path(ctypes.wstring_at(pointer, length.value - 1).strip())
    except (AttributeError, OSError):
        pass
    return Path(exe)


def launch_token(exe):
    """Argument the client expects on its command line: USA + its original base name."""
    return "USA" + original_name(exe).stem
