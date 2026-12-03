#!/usr/bin/env python3
"""End-to-end test of the real hullspace binary through a real pty. Only touches its own temp sandbox
(HOME and HULLSPACE_HOME are redirected). Never runs `caches --apply`, which acts machine-wide.
Usage: python3 tests/e2e.py target/release/hullspace"""
import hashlib, json, os, pty, re, select, shutil, subprocess, sys, time, signal
from pathlib import Path

import tempfile
SCRATCH = Path(tempfile.mkdtemp(prefix="hullspace-e2e-")).resolve()  # same volume as the sandbox, never your projects
SB = SCRATCH / "sb"
DEV, REM, DS, FH = SB/"dev", SB/"remotes", SB/"ds", SB/"home"
for d in (DEV, REM, FH): d.mkdir(parents=True)
BIN = str(Path(sys.argv[1]).resolve())
REAL = Path(os.path.expanduser("~/.hullspace"))
real_state = lambda: ((REAL/"index.json").stat().st_mtime if (REAL/"index.json").exists() else None, sorted(p.name for p in (REAL/"quarantine").iterdir()) if (REAL/"quarantine").exists() else [])
real_before = real_state()

ENV = dict(os.environ, HOME=str(FH), HULLSPACE_HOME=str(DS), GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1",
           GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t")
OLD = time.time() - 60*86400
OLDENV = dict(ENV, GIT_AUTHOR_DATE="@%d +0000" % OLD, GIT_COMMITTER_DATE="@%d +0000" % OLD)
results = []
def check(name, ok, detail=""):
    results.append((name, bool(ok)))
    print(("PASS " if ok else "FAIL ") + name + (f"   [{detail}]" if detail and not ok else ""), flush=True)

def g(cwd, *a, old=True, ok=True):
    r = subprocess.run(["git", "-c", "protocol.file.allow=always", *a], cwd=cwd, env=OLDENV if old else ENV, capture_output=True, text=True)
    if ok and r.returncode: raise SystemExit(f"git {a} in {cwd}: {r.stderr}")
    return r.stdout.strip()
def blob(p, mb=2):
    p.parent.mkdir(parents=True, exist_ok=True); p.write_bytes(os.urandom(int(mb*1024*1024)))
def tree_hash(p):
    h = hashlib.sha256()
    for f in sorted(x for x in Path(p).rglob("*") if x.is_file() and not x.is_symlink()):
        h.update(str(f.relative_to(p)).encode()); h.update(f.read_bytes())
    return h.hexdigest()

def new_repo(name, files=None, gitignore=".next\nnode_modules\ntarget\n.venv\n.env\nscratch\n"):
    """upstream + clone at dev/<name>, in sync. Published by fetching from the upstream side."""
    up = REM/name; up.mkdir(parents=True); g(up,"init","-q","-b","main")
    (up/".gitignore").write_text(gitignore); (up/"README").write_text("hi\n")
    for k,v in (files or {}).items():
        (up/k).parent.mkdir(parents=True, exist_ok=True); (up/k).write_text(v)
    g(up,"add","-A"); g(up,"commit","-qm","init")
    g(up,"config","receive.denyCurrentBranch","ignore")
    r = DEV/name; g(DEV,"clone","-q",str(up),str(r)); return r
def publish(main, branch):
    up = REM/main.name
    g(up,"fetch","-q","--no-recurse-submodules",str(main),f"{branch}:{branch}"); g(main,"fetch","-q","--no-recurse-submodules","origin")
def worktree(main, name, published=True):
    p = main.parent/f"{main.name}-{name}"
    g(main,"worktree","add","-q","-b",name,str(p))
    (p/f"{name}.txt").write_text("work\n"); g(p,"add","-A"); g(p,"commit","-qm",name)
    if published: publish(main,name)
    return p
def back(*paths):
    for p in paths:
        p = Path(p)
        if p.exists() or p.is_symlink():
            try: os.utime(p,(OLD,OLD),follow_symlinks=False)
            except OSError: pass
def back_repo(r):
    r = Path(r); d = r/".git"
    meta = Path(d.read_text().split("gitdir:")[1].strip()) if d.is_file() else d
    for f in ("index","HEAD","logs/HEAD"): back(meta/f)
    for f in r.iterdir():
        if f.name != ".git": back(f)
def ds(*a, input=None):
    return subprocess.run([BIN,*a],env=ENV,capture_output=True,text=True,input=input,stdin=None if input is not None else subprocess.DEVNULL)
def tty(args, answer, timeout=120):
    """Run under a pty; answer(prompt_tail)->reply when a known prompt appears."""
    m,s = pty.openpty()
    p = subprocess.Popen([BIN,*args],env=ENV,stdin=s,stdout=s,stderr=s,close_fds=True); os.close(s)
    out=""; seen=0; end=time.time()+timeout
    while time.time()<end:
        r,_,_ = select.select([m],[],[],0.2)
        if r:
            try: d=os.read(m,65536)
            except OSError: break
            if not d: break
            out+=d.decode(errors="replace")
        tail=out[seen:]
        if re.search(r"(\[y/N(/q)?\] |\[q\] quit: |cancels\): )$",tail):
            seen=len(out); os.write(m,(answer(tail)+"\n").encode())
        elif p.poll() is not None and not r: break
    try: p.wait(timeout=10)
    except subprocess.TimeoutExpired: p.kill(); out+="\n<<TIMEOUT>>"; p.wait()
    os.close(m); return out,p.returncode
def yes_all(word="yes"):
    """Approve everything, then type `word`. Permanent actions ask for a fresh word ("delete-4821"): when the
    prompt's word starts with `word-`, type the prompt's word, as a person reading it would."""
    def a(t):
        if "cancels)" in t:
            m_ = re.findall(r"Type '([^']+)' to proceed", t)
            return m_[-1] if m_ and m_[-1].startswith(word + "-") else word
        return "a" if "[q] quit" in t else "y"
    return a

# ---------- fixtures
main = new_repo("main-repo")
wt = {}
wt["safe"]=worktree(main,"safe")
wt["env"]=worktree(main,"env"); (wt["env"]/".env").write_text("SECRET=1\n")
wt["dirty"]=worktree(main,"dirty"); (wt["dirty"]/"README").write_text("edited\n")
wt["untracked"]=worktree(main,"untracked"); (wt["untracked"]/"notes.txt").write_text("n\n")
wt["unpushed"]=worktree(main,"unpushed",published=False)
wt["locked"]=worktree(main,"locked"); g(main,"worktree","lock",str(wt["locked"]))
wt["recent"]=worktree(main,"recent")
wt["detached"]=worktree(main,"detached"); g(wt["detached"],"checkout","-q","--detach")
(wt["detached"]/"d.txt").write_text("d\n"); g(wt["detached"],"add","-A"); g(wt["detached"],"commit","-qm","detached work")
wt["skipwt"]=worktree(main,"skipwt"); g(wt["skipwt"],"update-index","--skip-worktree","README"); (wt["skipwt"]/"README").write_text("hidden edit\n")
wt["assume"]=worktree(main,"assume"); g(wt["assume"],"update-index","--assume-unchanged","README"); (wt["assume"]/"README").write_text("hidden edit\n")
wt["busy"]=worktree(main,"busy")
wt["nested"]=worktree(main,"nested"); n=wt["nested"]/"scratch/exp"; n.mkdir(parents=True); g(n,"init","-q"); (n/"x").write_text("x"); g(n,"add","-A"); g(n,"commit","-qm","only copy")
wt["stash"]=worktree(main,"stash"); (wt["stash"]/"README").write_text("stashed\n"); g(wt["stash"],"stash")
blob(wt["safe"]/"target-ish.bin",0.1) if False else None

nr_up = DEV/"no-remote"; nr_up.mkdir(); g(nr_up,"init","-q","-b","main"); (nr_up/"a").write_text("a"); g(nr_up,"add","-A"); g(nr_up,"commit","-qm","x")
g(nr_up,"worktree","add","-q","-b","nr",str(DEV/"no-remote-wt"))

# submodules: a plain submodule must not look like a worktree; unpushed submodule work must block removal
lib_up = REM/"lib"; lib_up.mkdir(); g(lib_up,"init","-q","-b","main"); (lib_up/"l").write_text("l"); g(lib_up,"add","-A"); g(lib_up,"commit","-qm","l")
sup = new_repo("super")
up = REM/"super"; g(up,"submodule","add","-q",str(lib_up),"lib"); g(up,"commit","-qm","add sub"); g(sup,"pull","-q"); g(sup,"submodule","update","-q","--init")
wt["sub"]=sup.parent/"super-sub"; g(sup,"worktree","add","-q","-b","sub",str(wt["sub"])); g(wt["sub"],"submodule","update","-q","--init")
g(wt["sub"]/"lib","checkout","-q","-b","w"); (wt["sub"]/"lib"/"mine").write_text("m"); g(wt["sub"]/"lib","add","-A"); g(wt["sub"]/"lib","commit","-qm","unpushed in sub")
g(wt["sub"],"add","-A"); g(wt["sub"],"commit","-qm","bump"); publish(sup,"sub")

# artifacts
def project(name, sub=".next", lock="package-lock.json", repo=True, mb=2):
    if repo: p=new_repo(name)
    else: p=DEV/name; p.mkdir(parents=True)
    (p/"package.json").write_text("{}")
    if lock: (p/lock).write_text("{}")
    a=p/sub
    if sub==".next": blob(a/"cache/x",mb); (a/"BUILD_ID").write_text("x")
    return p,a
art={}
art["next"]=project("p-next")
art["space"]=project("p space ü",repo=False)
art["nm"]=project("p-nm",sub="node_modules"); blob(art["nm"][1]/"left/index.js"); (art["nm"][1]/".package-lock.json").write_text("{}")
art["nolock"]=project("p-nolock",sub="node_modules",lock=None); blob(art["nolock"][1]/"left/index.js"); (art["nolock"][1]/".package-lock.json").write_text("{}")
t=new_repo("p-target"); (t/"Cargo.toml").write_text("[package]\nname='x'\n"); blob(t/"target/debug/x"); (t/"target/CACHEDIR.TAG").write_text("x"); (t/"target/.rustc_info.json").write_text("{}"); art["target"]=(t,t/"target")
art["recent"]=project("p-recent")
art["busy"]=project("p-busy")
art["vanish"]=project("p-vanish")
art["activity"]=project("p-activity")
art["trk_pushed"]=project("p-trk-pushed")
art["trk_dirty"]=project("p-trk-dirty")
art["trk_unpushed"]=project("p-trk-unpushed")
art["trk_noremote"]=(None,None)
for key in ("trk_pushed","trk_dirty","trk_unpushed"):
    p,a=art[key]; (p/".gitignore").write_text("node_modules\n"); g(p,"add","-A"); g(p,"commit","-qm","track .next"); g(REM/p.name,"fetch","-q","-u",str(p),"main:main"); g(p,"fetch","-q","origin")
(art["trk_dirty"][1]/"BUILD_ID").write_text("hand edit\n")
g(art["trk_unpushed"][0],"commit","-q","--allow-empty","-m","local only")
# venv holding an editable checkout with unpushed commits
vp,va=project("p-venv",sub=".venv"); va.mkdir(); (va/"pyvenv.cfg").write_text("home=/x\n"); (vp/"uv.lock").write_text(""); (vp/"requirements.txt").write_text(""); blob(va/"lib/x")
es=va/"src/editable"; es.mkdir(parents=True); g(es,"init","-q","-b","main"); (es/"mine.py").write_text("x"); g(es,"add","-A"); g(es,"commit","-qm","only copy of this work")
art["venv"]=(vp,va)
# symlink pretending to be an artifact; target must survive
ext=SB/"precious"; blob(ext/"data"); lp=new_repo("p-link"); (lp/"package.json").write_text("{}"); (lp/"package-lock.json").write_text("{}"); (lp/".next").symlink_to(ext)
# read-only tree inside an artifact (purge must still work)
ro=art["next"][1]/"cache/ro"; ro.mkdir(); (ro/"f").write_text("x"); 

everything=[main,sup,nr_up,DEV/"no-remote-wt",sup/"lib",*wt.values()]+[v[0] for v in art.values() if v[0]]+[lp]
for r in everything:
    if (Path(r)/".git").exists(): back_repo(r)
    for f in ("package.json","package-lock.json","Cargo.toml","uv.lock","requirements.txt"): back(Path(r)/f)
for k,(p,a) in art.items():
    if a is None: continue
    if not p: continue
    for f in ("package.json","package-lock.json","Cargo.toml","uv.lock","requirements.txt"): back(p/f)
    if a.exists():
        for x in a.rglob("*"): back(x)
        back(a)
    back(p)
ro.chmod(0o555)
back(ro); back(art["next"][1]/"cache")
# recent ones really are recent
g(wt["recent"],"commit","-q","--allow-empty","-m","new",old=False); publish(main,"recent")
g(art["recent"][0],"commit","-q","--allow-empty","-m","new",old=False); g(REM/"p-recent","fetch","-q","-u",str(art["recent"][0]),"main:main"); g(art["recent"][0],"fetch","-q","origin")
for k in ("safe",): pass
back_repo(main); back_repo(sup)

# ---------- read-only commands & scan
r=ds("scan",str(DEV)); check("scan succeeds",r.returncode==0,r.stderr[-300:])
check("scan of a missing folder errors cleanly",ds("scan",str(SB/"nope")).returncode!=0)
for c in ("report","clean","worktrees","migrate-check"):
    r=ds(c); check(f"`{c}` runs",r.returncode==0,(r.stdout+r.stderr)[-300:])
r=ds("security",str(DEV)); check("`security` runs",r.returncode==0,r.stderr[-200:])

idx=json.loads((DS/"index.json").read_text())
wt_out=ds("worktrees").stdout
safe_names=[l.split()[1] for l in wt_out.splitlines() if l.strip().startswith("✓ ") and "=" not in l.split()[1]]
print("offered worktrees:",safe_names)
check("worktree with a nested repo isn't marked safe in the list","main-repo-nested" not in safe_names)
check("plain submodule isn't listed as a worktree", not any(x["path"].endswith("/super/lib") and x["is_worktree"] for x in idx["repos"]))

# ---------- consent refusals (nothing may move)
snap=lambda: sorted(str(p) for p in DEV.iterdir())
before=snap()
for args in (["clean","--apply"],["worktrees","--remove"]):
    r=ds(*args); check(f"no terminal → `{' '.join(args)}` refuses",r.returncode!=0 and "refusing" in (r.stderr+r.stdout))
out,_=tty(["clean","--apply"],yes_all("nope")); check("wrong confirmation word changes nothing",art["next"][1].exists() and "Cancelled" in out)
out,_=tty(["clean","--apply"],lambda t:"s" if "[q] quit" in t else "y"); check("skipping every group changes nothing",art["next"][1].exists() and "nothing changed" in out)
check("no batch created by refusals",not any((DS/"quarantine").glob("*/manifest.json")) if (DS/"quarantine").exists() else True)

# ---------- state changes between scan and approval
shutil.rmtree(art["vanish"][1])
g(art["activity"][0],"commit","-q","--allow-empty","-m","started working again",old=False)
os.utime(art["activity"][0]/"package.json")
busy_procs=[subprocess.Popen(["sleep","600"],cwd=wt["busy"]),subprocess.Popen(["sleep","600"],cwd=art["busy"][0])]
time.sleep(0.5)

# ---------- clean --apply
hashes={k:tree_hash(v[1]) for k,v in art.items() if k in("next","space","nm","target") }
out,rc=tty(["clean","--apply"],yes_all()); (SCRATCH/"clean.out").write_text(out)
check("clean --apply exits 0",rc==0,out[-400:])
for k in ("next","space","nm","target"): check(f"artifact {k} moved to quarantine",not art[k][1].exists(),out[-200:])
check("source files beside artifacts untouched",(art["next"][0]/"package.json").exists() and (art["next"][0]/"README").exists())
check("protected: no-lockfile node_modules",art["nolock"][1].exists())
check("protected: recently active project",art["recent"][1].exists())
check("protected: venv holding a nested git repo with unpushed work",art["venv"][1].exists() and (es/"mine.py").exists())
check("protected: tracked .next with uncommitted edit",art["trk_dirty"][1].exists())
check("protected: tracked .next with unpushed commits",art["trk_unpushed"][1].exists())
check("YOUR RULE: tracked but fully pushed .next IS offered",not art["trk_pushed"][1].exists())
check("symlink artifact untouched, its target intact",(lp/".next").is_symlink() and (ext/"data").exists())
check("skipped: project that became active after the scan",art["activity"][1].exists())
check("skipped: project with a running process in it",art["busy"][1].exists())
check("vanished item doesn't crash the run","Traceback" not in out and rc==0)

# ---------- worktrees --remove
stash_before=g(main,"stash","list")
head_safe=g(wt["safe"],"rev-parse","HEAD"); hash_env=tree_hash(wt["env"])
out,rc=tty(["worktrees","--remove"],yes_all()); (SCRATCH/"wt.out").write_text(out)
check("worktrees --remove exits 0",rc==0,out[-400:])
check("clean pushed worktree moved",not wt["safe"].exists(),out[-300:])
check(".env worktree moved WITH a warning",not wt["env"].exists() and ".env" in out,out[-300:])
for k in ("dirty","untracked","unpushed","locked","recent","detached"): check(f"protected worktree: {k}",wt[k].exists())
check("protected worktree: hidden skip-worktree edit",wt["skipwt"].exists())
check("protected worktree: hidden assume-unchanged edit",wt["assume"].exists())
check("protected worktree: submodule with unpushed commits",wt["sub"].exists())
check("protected worktree: running process inside",wt["busy"].exists())
check("protected worktree: nested git repo in an ignored folder",wt["nested"].exists())
check("protected worktree: repo with no remote",(DEV/"no-remote-wt").exists())
check("main checkouts never removed",main.exists() and sup.exists() and (sup/"lib/l").exists())
check("stash survives removal of the worktree",g(main,"stash","list")==stash_before and bool(stash_before))
wl=g(main,"worktree","list","--porcelain")
check("quarantined worktree is locked in git",f"worktree {wt['safe'].resolve()}" in wl.replace("/private/private","/private") or "quarantined by hullspace" in wl)
g(main,"worktree","prune"); check("`git worktree prune` can't drop quarantined metadata",(main/".git/worktrees").exists() and any((main/".git/worktrees").iterdir()) and "quarantined by hullspace" in g(main,"worktree","list","--porcelain"))
for p in busy_procs: p.kill()

# ---------- restore
def batches(): return sorted(json.loads(p.read_text())["id"] for p in (DS/"quarantine").glob("*/manifest.json")) if (DS/"quarantine").exists() else []
bs=batches(); check("two quarantine batches exist",len(bs)==2,str(bs))
art_b=next(b for b in bs if any(e["what"]!="worktree" for e in json.loads((DS/f"quarantine/{b}/manifest.json").read_text())["entries"]))
wt_b=next(b for b in bs if b!=art_b)
# occupied destination: don't overwrite
art["next"][1].mkdir(); (art["next"][1]/"rebuilt").write_text("new build")
out,rc=tty(["restore",art_b],yes_all()); 
check("restore never overwrites a rebuilt folder",(art["next"][1]/"rebuilt").read_text()=="new build" and "already exists" in out,out[-300:])
for k in ("space","nm","target"): check(f"restored {k} byte-identical",art[k][1].exists() and tree_hash(art[k][1])==hashes[k])
check("the unrestored item still sits in quarantine",any(e["original"].endswith("p-next/.next") and not e["restored"] for e in json.loads((DS/f"quarantine/{art_b}/manifest.json").read_text())["entries"]))
out,rc=tty(["restore",wt_b],yes_all())
check("worktree restored",wt["safe"].exists() and wt["env"].exists(),out[-300:])
check("restored worktree: same HEAD, clean status",g(wt["safe"],"rev-parse","HEAD")==head_safe and g(wt["safe"],"status","--porcelain")=="")
check("restored .env intact, files byte-identical",tree_hash(wt["env"])==hash_env)
check("restored worktree unlocked and healthy","quarantined by hullspace" not in g(main,"worktree","list","--porcelain") and "prunable" not in g(main,"worktree","list","--porcelain"))
g(wt["safe"],"commit","-q","--allow-empty","-m","git still works in restored worktree")
g(wt["safe"],"reset","-q","--hard","HEAD~1")

# ---------- purge
for k in ("safe",): back_repo(wt[k])
back_repo(wt["env"])
ds("scan",str(DEV))
out,rc=tty(["worktrees","--remove"],lambda t:"yes" if "cancels)" in t else ("y" if str(wt["safe"].name) in t or "env" in t else "n"))
check("re-quarantine worktrees after restore",not wt["safe"].exists(),out[-300:])
out,rc=tty(["purge"],yes_all("delete")); check("plain purge offers nothing before retention","Nothing is due" in out and not wt["safe"].exists(),out[-200:])
qdir=DS/"quarantine"
sz=lambda: sum(1 for _ in qdir.rglob("*"))
n=sz()
out,rc=tty(["purge","--all"],yes_all("yes")); check("purge refuses 'yes', needs its delete-NNNN word",sz()==n and "Cancelled" in out,out[-300:])
check("purge warns about local-only .env before deleting",".env" in out or "LOCAL-ONLY" in out,out[-400:])
# tampered manifest must not let purge delete outside quarantine
victim=SB/"victim"; blob(victim/"keep",0.1)
bid=[b for b in batches()][-1]; mf=qdir/bid/"manifest.json"; mj=json.loads(mf.read_text()); orig=json.dumps(mj)
tam=json.loads(orig); tam["entries"].append({**tam["entries"][0],"id":99,"stored":str(victim),"original":str(SB/"x"),"restored":False,"main_repo":str(main),"gitdir":str(SB/"nogit")}); mf.write_text(json.dumps(tam))
out,rc=tty(["purge","--all"],yes_all("delete"))
check("purge never deletes outside quarantine, even with a tampered manifest",(victim/"keep").exists(),out[-300:])
check("tampered entry reported, not silently dropped","outside quarantine" in out,out[-300:])
mj2=json.loads(mf.read_text()); mj2["entries"]=[e for e in mj2["entries"] if e["id"]!=99]
if mj2["entries"]: mf.write_text(json.dumps(mj2))
else: shutil.rmtree(qdir/bid)
out,rc=tty(["purge","--all"],yes_all("delete")) if batches() else (out,0)
check("purge completed despite a read-only folder inside",not list(qdir.glob("*/*.next*")) and not any(qdir.iterdir()),out[-500:]+" :: "+str(list(qdir.rglob('*'))[:6]))
check("purge left nothing unaccounted for in quarantine",not any(qdir.iterdir()) if qdir.exists() else True)
check("after purge: branches remain in main repo",g(main,"rev-parse","--verify","safe")!="" and g(main,"rev-parse","--verify","env")!="")
wl=g(main,"worktree","list","--porcelain"); check("after purge: no stale git metadata",str(wt["safe"].name) not in wl)
g(main,"worktree","add","-q",str(wt["safe"]),"safe"); check("after purge: worktree can be recreated from its branch",(wt["safe"]/"safe.txt").exists())
check("other projects and protected worktrees still intact",all(wt[k].exists() for k in ("dirty","unpushed","skipwt")) and (art["venv"][1]/"src/editable/mine.py").exists() and (art["nolock"][1]).exists())

# ---------- interrupted move: record written, rename never happened
ip=art["recent"][1]; idir=qdir/"999"; idir.mkdir(parents=True,exist_ok=True)
(idir/"manifest.json").write_text(json.dumps({"id":"999","created":int(time.time()),"entries":[{"id":0,"original":str(ip),"stored":str(idir/"0-.next"),"what":"next-build","bytes":1,"reason":"","main_repo":None,"gitdir":None,"restored":False}]}))
before=tree_hash(ip); out,rc=tty(["restore","999"],yes_all())
check("interrupted move: restore recognizes the item never left",rc==0 and tree_hash(ip)==before and not idir.exists(),out[-300:])
# stored present, original gone: rename happened, crash before anything else
ip2=art["busy"][1]; h2=tree_hash(ip2); idir=qdir/"998"; idir.mkdir(parents=True); shutil.move(str(ip2),str(idir/"0-.next"))
(idir/"manifest.json").write_text(json.dumps({"id":"998","created":int(time.time()),"entries":[{"id":0,"original":str(ip2),"stored":str(idir/"0-.next"),"what":"next-build","bytes":1,"reason":"","main_repo":None,"gitdir":None,"restored":False}]}))
out,rc=tty(["restore","998"],yes_all()); check("interrupted batch: item restored intact",ip2.exists() and tree_hash(ip2)==h2,out[-300:])

# ---------- other volume: must refuse, never copy+delete
img=SCRATCH/"vol.dmg"
r=subprocess.run(["hdiutil","create","-size","20m","-fs","APFS","-volname","dsE2E","-ov",str(img)],capture_output=True,text=True)
if r.returncode==0:
    a=subprocess.run(["hdiutil","attach","-nobrowse","-mountrandom",str(SCRATCH),str(img)],capture_output=True,text=True)
    mp=[l.split("\t")[-1].strip() for l in a.stdout.splitlines() if str(SCRATCH) in l or "Volumes" in l]
    if mp:
        vol=Path(mp[-1]); vp=vol/"proj"; vp.mkdir(); (vp/"package.json").write_text("{}"); blob(vp/".next/cache/x"); (vp/".next/BUILD_ID").write_text("x")
        # Files inside count toward "last used" too, so age every one of them, innermost first.
        back(vp/".next/cache/x", vp/".next/BUILD_ID", vp/".next/cache", vp/"package.json", vp/".next", vp)
        ds("scan",str(vol)); out,rc=tty(["clean","--apply"],yes_all())
        check("other volume: refused and left in place",(vp/".next/cache/x").exists() and "different volume" in out,out[-300:])
        subprocess.run(["hdiutil","detach",str(vol),"-force"],capture_output=True)
    else: print("SKIP other-volume: couldn't mount",a.stderr)
    img.unlink(missing_ok=True)
else: print("SKIP other-volume:",r.stderr)

# ---------- the real ~/.hullspace must be unchanged
check("REAL ~/.hullspace untouched by this test",real_before==real_state())
f=[n for n,o in results if not o]
print(f"\n{len(results)-len(f)}/{len(results)} passed"); 
for n in f: print("  FAILED:",n)
if not f:  # keep the sandbox for debugging only when something failed
    subprocess.run(["chmod", "-R", "u+w", str(SCRATCH)]); shutil.rmtree(SCRATCH, ignore_errors=True)
sys.exit(1 if f else 0)
