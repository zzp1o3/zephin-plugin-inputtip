"""把编译好的插件 exe 与 package/ 目录打包为可发布的插件 zip。"""
import pathlib
import zipfile

root = pathlib.Path(__file__).resolve().parent
repo = root.parent.parent
exe = repo / "target" / "release" / "zephin-plugin-inputtip.exe"
out = repo / "assets" / "plugins" / "inputtip-cursor-1.0.0.zip"
out.parent.mkdir(parents=True, exist_ok=True)
pkg = root / "package"
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for path in sorted(pkg.rglob("*")):
        if path.is_file():
            z.write(path, path.relative_to(pkg).as_posix())
    z.write(exe, "plugin.exe")
print(out, out.stat().st_size)
