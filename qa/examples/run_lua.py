"""Execute a Lua test using the same x64 lua51.dll as NodeLane Island."""
import ctypes as C
from contextlib import contextmanager
import os
from pathlib import Path
import sys


@contextmanager
def runtime(dll_path):
    dll_path = Path(dll_path).resolve()
    with os.add_dll_directory(str(dll_path.parent)):
        lua = C.CDLL(str(dll_path))
    ptr, integer, string = C.c_void_p, C.c_int, C.c_char_p

    def bind(name, result, *args):
        f = getattr(lua, name)
        f.argtypes, f.restype = args, result
        return f

    state = bind("luaL_newstate", ptr)()
    if not state:
        raise MemoryError()
    try:
        bind("luaL_openlibs", None, ptr)(state)
        def evaluate(script):
            rc = bind("luaL_loadstring", integer, ptr, string)(state, script.encode("utf-8"))
            if not rc:
                rc = bind("lua_pcall", integer, ptr, integer, integer, integer)(state, 0, 0, 0)
            if rc:
                reason = bind("lua_tolstring", string, ptr, integer, ptr)(state, -1, None)
                raise RuntimeError((reason or b"Lua error").decode("utf-8", "replace"))
        yield evaluate
    finally:
        bind("lua_close", None, ptr)(state)


if __name__ == "__main__":
    with runtime(sys.argv[1]) as run:
        run(Path(sys.argv[2]).read_text(encoding="utf-8"))
