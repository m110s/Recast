#!/usr/bin/env python3
# Zamena za `xxd -i [-n ime] ulaz izlaz` samo za build libvmaf-a (ugrađeni VMAF modeli);
# GNOME SDK nema xxd (deo vim-a). Bez ulaza (meson proverava `xxd -n test`) → izlaz 0.
import re
import sys

args = sys.argv[1:]
name = None
files = []
i = 0
while i < len(args):
    if args[i] == "-i":
        pass
    elif args[i] == "-n":
        i += 1
        name = args[i]
    else:
        files.append(args[i])
    i += 1
if not files:
    sys.exit(0)
data = open(files[0], "rb").read()
# Kao pravi xxd: znaci koji ne smeju u C imenu → „_“.
name = re.sub(r"[^0-9A-Za-z_]", "_", name if name is not None else files[0])
if name[0].isdigit():
    name = "__" + name
lines = []
for j in range(0, len(data), 12):
    lines.append("  " + ", ".join(f"0x{b:02x}" for b in data[j:j + 12]))
text = f"unsigned char {name}[] = {{\n" + ",\n".join(lines) + f"\n}};\nunsigned int {name}_len = {len(data)};\n"
out = open(files[1], "w") if len(files) > 1 else sys.stdout
out.write(text)
