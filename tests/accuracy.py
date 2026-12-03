#!/usr/bin/env python3
"""Are hullspace's numbers real? Compares them with `du` and with the actual change in `df` free space
after a real purge, for each way files can share disk blocks. Only touches its own temp sandbox.
Usage: python3 tests/accuracy.py target/release/hullspace   (temporarily writes about 2 GB)"""
import json, os, pty, re, select, shutil, subprocess, sys, tempfile, time
from pathlib import Path

BIN = str(Path(sys.argv[1]).resolve())
MB = 1024 * 1024
SIZE = 400 * MB
TOL = 60 * MB  # allowed noise from everything else writing to this disk during a test
SCRATCH = Path(tempfile.mkdtemp(prefix="hullspace-accuracy-")).resolve()
ENV = dict(os.environ, HOME=str(SCRATCH/"home"), HULLSPACE_HOME=str(SCRATCH/"ds"))
(SCRATCH/"home").mkdir()
OLD = time.time() - 60*86400
fails = 0

def free():
    """df's Available, once it stops moving (APFS frees blocks asynchronously)."""
    subprocess.run(["sync"]); last = None
    for _ in range(30):
        v = int(subprocess.run(["df", "-k", str(SCRATCH)], capture_output=True, text=True).stdout.splitlines()[1].split()[3]) * 1024
        if last is not None and abs(v - last) < 2*MB: return v
        last = v; time.sleep(1)
    return last
def du(p): return int(subprocess.run(["du", "-sk", str(p)], capture_output=True, text=True).stdout.split()[0]) * 1024
def rnd(p):
    p.parent.mkdir(parents=True, exist_ok=True)
    with open(p, "wb") as f:
        for _ in range(SIZE // (8*MB)): f.write(os.urandom(8*MB))
def tty(args, word):
    m, s = pty.openpty()
    p = subprocess.Popen([BIN, *args], env=ENV, stdin=s, stdout=s, stderr=s, close_fds=True); os.close(s)
    out, seen = "", 0; end = time.time() + 180
    while time.time() < end:
        r, _, _ = select.select([m], [], [], 0.2)
        if r:
            try: d = os.read(m, 65536)
            except OSError: break
            if not d: break
            out += d.decode(errors="replace")
        tail = out[seen:]
        if re.search(r"(\[y/N(/q)?\] |\[q\] quit: |cancels\): )$", tail):
            seen = len(out); os.write(m, ((word if "cancels)" in tail else "a" if "[q] quit" in tail else "y") + "\n").encode())
        elif p.poll() is not None and not r: break
    p.wait(timeout=20); os.close(m); return out
def gb(n): return f"{n/MB:7.0f} MB"

def case(name, build, want_alloc, want_freed):
    """want_* in units of SIZE."""
    global fails
    root = SCRATCH/"dev"/re.sub(r"\W+", "-", name); proj = root/"proj"; art = proj/".next"
    art.mkdir(parents=True); (art/"BUILD_ID").write_text("x"); (proj/"package.json").write_text("{}"); (proj/"package-lock.json").write_text("{}")
    build(art, SCRATCH/"outside"/root.name)
    for p in (art, art/"cache", proj/"package.json", proj): 
        if p.exists(): os.utime(p, (OLD, OLD))
    subprocess.run([BIN, "scan", str(root)], env=ENV, capture_output=True, check=True)
    a = json.loads((SCRATCH/"ds/index.json").read_text())["artifacts"][0]["size"]
    d, f0 = du(art), free()
    out = tty(["clean", "--apply"], "yes")
    moved = not art.exists()
    f1 = free()
    if moved:  # offered: go through hullspace's own quarantine + purge
        out = tty(["purge", "--all"], "delete"); how = "purge"
    else:      # too small to offer: delete in the sandbox to learn the true figure
        shutil.rmtree(art); out = ""; how = "rm"
    f2 = free()
    freed = f2 - f0
    ok_du = abs(a["allocated"] - d) < 16*MB
    ok_pred = abs(a["reclaimable"] - freed) < TOL
    conservative = a["reclaimable"] <= freed + TOL
    ok_q = abs(f1 - f0) < TOL
    ok_want = abs(a["allocated"] - want_alloc*SIZE) < 16*MB and abs(freed - want_freed*SIZE) < TOL
    status = "PASS" if ok_du and ok_pred and ok_q and ok_want else ("LOW " if ok_du and conservative and ok_q else "FAIL")
    if status == "FAIL": fails += 1
    print(f"{status} {name:<44} du {gb(d)} | hullspace total {gb(a['allocated'])} | predicted frees {gb(a['reclaimable'])} | ACTUALLY freed {gb(freed)} via {how:<5} | quarantine alone freed {gb(f1-f0)}", flush=True)
    m = re.search(r"Disk free.*", out)
    if m: print("     purge said:", m.group(0).strip())

def unique(a, _): rnd(a/"cache/blob")
def clone_out(a, o): rnd(o/"store"); a.joinpath("cache").mkdir(); subprocess.run(["cp", "-c", str(o/"store"), str(a/"cache/blob")], check=True)
def link_in(a, _): rnd(a/"cache/blob"); os.link(a/"cache/blob", a/"cache/blob2")
def link_out(a, o): rnd(o/"store"); a.joinpath("cache").mkdir(); os.link(o/"store", a/"cache/blob")
def clone_in(a, _): rnd(a/"cache/blob"); subprocess.run(["cp", "-c", str(a/"cache/blob"), str(a/"cache/blob2")], check=True)
def sparse(a, _):
    (a/"cache").mkdir()
    with open(a/"cache/blob", "wb") as f: f.truncate(SIZE)

print(f"disk free at start: {free()/2**30:.1f} GB\n")
case("unique files (normal build output)", unique, 1, 1)
case("hardlinks inside the folder (cargo does this)", link_in, 1, 1)
case("hardlink to a file outside (package store)", link_out, 1, 0)
case("APFS clone of a file outside (pnpm, bun)", clone_out, 1, 0)
case("sparse file (looks big, uses nothing)", sparse, 0, 0)
case("APFS clones of each other, inside the folder", clone_in, 2, 1)
subprocess.run(["chmod", "-R", "u+w", str(SCRATCH)]); shutil.rmtree(SCRATCH, ignore_errors=True)
print(f"\ndisk free at end: {int(subprocess.run(['df','-k',str(Path.home())],capture_output=True,text=True).stdout.splitlines()[1].split()[3])/2**20:.1f} GB")
print("\nLOW = hullspace promised less than it delivered (safe direction). FAIL = wrong.")
sys.exit(1 if fails else 0)
