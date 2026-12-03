#!/usr/bin/env python3
"""Drives the REAL desktop app: real WebKit window, real React, real Tauri IPC, real core.
A script runs inside the window, clicking buttons and typing as a person would, and checks the filesystem.

  python3 tests/ui.py <e2e-binary> sandbox    # full cleanup flow, on a temp sandbox
  python3 tests/ui.py <e2e-binary> readonly   # your real data; only navigates and reads what's on screen

Build the binary with: cd app && pnpm tauri build --no-bundle --features e2e
A hullspace window appears for a moment while this runs."""
import json, os, shutil, subprocess, sys, tempfile, time, re
from pathlib import Path

BIN, MODE = str(Path(sys.argv[1]).resolve()), sys.argv[2]
SCRATCH = Path(tempfile.mkdtemp(prefix="hullspace-ui-")).resolve()
MB = 1024*1024
OLD = time.time()-60*86400

COMMON = r"""
(async () => {
const R = {checks: [], values: {}, errors: []};
window.addEventListener('error', e => R.errors.push('error: ' + e.message));
window.addEventListener('unhandledrejection', e => R.errors.push('rejection: ' + e.reason));
const origErr = console.error; console.error = (...a) => { R.errors.push('console: ' + a.join(' ')); origErr(...a); };
const inv = window.__TAURI_INTERNALS__.invoke;
const sleep = ms => inv('e2e_sleep', {ms});
const log = l => { inv('e2e_log', {line: l}); };
const check = (name, ok, detail) => { log((ok ? 'PASS ' : 'FAIL ') + name); R.checks.push({name, ok: !!ok, detail: detail === undefined ? '' : String(detail)}); };
const val = (k, v) => { R.values[k] = v; };
const body = () => document.body.innerText;
const waitFor = async (fn, what, ms = 60000) => {
  log('wait ' + what);
  const end = Date.now() + ms;
  while (Date.now() < end) { const v = fn(); if (v) return v; await sleep(100); }
  throw new Error('timed out waiting for: ' + what + ' | screen: ' + body().slice(0, 400));
};
const btn = re => [...document.querySelectorAll('button')].find(b => re.test(b.innerText));
const nav = async label => { log('nav ' + label + ' visibility=' + document.visibilityState); btn(new RegExp('^' + label + '$')).click(); await sleep(300); };
const dlg = () => document.querySelector('[role=dialog]');
const type = (v) => { const i = dlg().querySelector('input'); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(i, v); i.dispatchEvent(new Event('input', {bubbles: true})); };
const exists = path => inv('e2e_exists', {path});
const stat = label => { const el = [...document.querySelectorAll('div')].find(d => d.children.length === 0 && d.innerText === label); return el ? el.parentElement.innerText.split('\n')[1] : null; };
const diskText = () => (body().match(/([\d.]+ [KMGT]?B)\s+free/) || [])[1];
const finish = async () => { await inv('e2e_report', {json: JSON.stringify(R)}); };
try {
log('script started; visibility=' + document.visibilityState);
"""
END = r"""
} catch (e) { R.errors.push('FATAL ' + e.message); }
await finish();
})();
"""

SANDBOX = r"""
const P = __PATHS__;
await waitFor(() => /Scan your projects/.test(body()), 'empty state');
check('first launch shows the empty state, before any scan', true);
btn(/Start scan/).click();
await waitFor(() => stat('Actually reclaimable'), 'overview after scan');
check('Start scan button works and Overview appears', true);
val('ui_reclaimable', stat('Actually reclaimable')); val('ui_offered', stat('Offered by your policy')); val('ui_wt_safe', stat('Worktrees safe to remove'));
val('ui_disk_free_start', diskText());
check('Disk shows when it was last read', /Read (just now|\d+s ago)/.test(body()), (body().match(/Read [^\n]*ago|Read just now|Out of date[^\n]*|Read failed/)||[])[0]);
check('Disk shows how old the scan is', /Scanned (just now|\d+[smhd] ago)|Scanning/.test(body()));

check('treemap draws the real projects', /p-next/.test(body()) || document.querySelectorAll('.absolute.overflow-hidden').length > 0);

await nav('Artifacts');
await waitFor(() => /offered ·/.test(body()), 'artifact list');
val('ui_artifact_footer', body().match(/\d+ offered · [\d.]+ \w+/)[0]);
check('protected items hidden from the selectable list', !/p-nolock/.test(body()));
const showProt = [...document.querySelectorAll('label')].find(l => /protected/.test(l.innerText));
showProt.querySelector('button').click(); await sleep(300);
check('"Show protected" reveals the locked item with its reason', /p-nolock/.test(body()) && /no lockfile/.test(body()), body().slice(0,300));
showProt.querySelector('button').click(); await sleep(200);

// The gate itself refuses protected items, even if the UI were bypassed.
let refused = false; try { await inv('propose', {action: {type: 'quarantine-artifacts', paths: [P.protected_nm]}}); } catch (e) { refused = /protected/.test(String(e)); }
check('core refuses a protected item even when the UI is bypassed', refused);

const selectAll = async () => { await waitFor(() => /offered ·/.test(body()), 'list'); document.querySelector('[aria-label="Select all shown"]').click(); await sleep(200); };
const review = async re => { btn(re).click(); await waitFor(() => dlg() && /to confirm/.test(dlg().innerText), 'consent dialog'); };

await selectAll();
val('ui_selected', body().match(/\d+ selected · [\d.]+ \w+/)[0]);
await review(/Review \d+ items/);
val('ui_dialog_title', dlg().querySelector('h2').innerText);
const confirmBtn = () => btn(/Move to quarantine/);
check('confirm is disabled with nothing typed', confirmBtn().disabled);
type('nope'); await sleep(150);
check('confirm stays disabled for the wrong word', confirmBtn().disabled);
check('nothing moved while the dialog is open', await exists(P.next));
btn(/^Cancel$/).click(); await sleep(300);
check('Cancel closes the dialog and moves nothing', !dlg() && await exists(P.next));

await sleep(200);
await review(/Review \d+ items/);
type('yes'); await sleep(150);
check('confirm enables after typing yes', !confirmBtn().disabled);
confirmBtn().click();
await waitFor(() => dlg() && dlg().querySelector('h2')?.innerText === 'Done', 'done dialog');
val('ui_done_text', dlg().innerText.replace(/\s+/g, ' ').slice(0, 300));
check('after confirm: the folder really is gone from the project', !(await exists(P.next)) && !(await exists(P.nm)));
check('after confirm: source beside it is untouched', await exists(P.next_pkg));
check('after confirm: protected item still there', await exists(P.protected_nm));

// Undo right from the dialog
btn(/Undo/).click();
await waitFor(() => dlg() && /to confirm/.test(dlg().innerText), 'undo review');
type('yes'); await sleep(150); btn(/Restore|Move to quarantine/).click();
await waitFor(() => dlg() && dlg().querySelector('h2')?.innerText === 'Done', 'undo done');
check('Undo button really restores the folder', await exists(P.next) && await exists(P.next_blob));
[...dlg().querySelectorAll('button')].filter(b => /Close|Done/.test(b.innerText))[0]?.click(); await sleep(400);
check('done dialog closes', !dlg());

// Quarantine again; Quarantine tab
await nav('Artifacts'); await selectAll(); await review(/Review \d+ items/);
type('yes'); await sleep(150); confirmBtn().click();
await waitFor(() => dlg() && dlg().querySelector('h2')?.innerText === 'Done', 'done 2');
[...dlg().querySelectorAll('button')].filter(b => /Close|Done/.test(b.innerText))[0]?.click(); await sleep(400);
await nav('Quarantine');
await waitFor(() => /batches ·/.test(body()), 'quarantine list');
val('ui_quarantine_header', body().match(/\d+ batches · [\d.]+ \w+ held/)[0]);
check('quarantine lists the moved folders', /p-next/.test(body()));
val('ui_disk_free_quarantined', diskText());

// Purge: needs the word "delete"
btn(/Purge all/).click();
await waitFor(() => dlg() && /to confirm/.test(dlg().innerText), 'purge review');
const del = () => btn(/Delete permanently/);
type('yes'); await sleep(150);
check('purge refuses "yes"', del().disabled);
type('delete'); await sleep(150);
check('purge enables on "delete"', !del().disabled);
val('ui_purge_dialog', dlg().innerText.replace(/\s+/g, ' ').slice(0, 300));
del().click();
await waitFor(() => dlg() && dlg().querySelector('h2')?.innerText === 'Done', 'purge done');
[...dlg().querySelectorAll('button')].filter(b => /Close|Done/.test(b.innerText))[0]?.click(); await sleep(1500);
check('purge: quarantine is empty on screen', /Quarantine is empty/.test(body()), body().slice(0,200));
check('purge: folders still gone, source kept', !(await exists(P.next)) && await exists(P.next_pkg));

// Worktrees
await nav('Worktrees');
await waitFor(() => /linked worktrees/.test(body()), 'worktrees');
val('ui_wt_header', body().match(/\d+ linked worktrees · \d+ safe/)[0]);
check('dirty worktree shown with its reason', /dirty/.test(body()) && /changed/.test(body()));
const row = [...document.querySelectorAll('.grid')].find(r => /wt-safeenv/.test(r.innerText) || /repo-safeenv/.test(r.innerText));
row.querySelector('button').click(); await sleep(200);
await review(/Review 1 worktrees/);
check('worktree dialog warns about the local-only .env', /\.env/.test(dlg().innerText), dlg().innerText.slice(0,300));
type('yes'); await sleep(150); confirmBtn().click();
await waitFor(() => dlg() && dlg().querySelector('h2')?.innerText === 'Done', 'wt done');
check('worktree really moved; dirty one untouched', !(await exists(P.wt_safe)) && await exists(P.wt_dirty));
[...dlg().querySelectorAll('button')].filter(b => /Close|Done/.test(b.innerText))[0]?.click(); await sleep(400);
await nav('Quarantine');
await waitFor(() => /Restore batch/.test(body()), 'wt in quarantine');
check('quarantine warns the worktree has local-only files', /LOCAL-ONLY/.test(body()));
btn(/Restore batch/).click();
await waitFor(() => dlg() && /to confirm/.test(dlg().innerText), 'restore review');
type('yes'); await sleep(150); [...dlg().querySelectorAll('button')].filter(b => !/Cancel/.test(b.innerText) && !b.disabled).pop().click();
await waitFor(() => dlg() && dlg().querySelector('h2')?.innerText === 'Done', 'restore done');
check('Restore batch brings the worktree back with its .env', await exists(P.wt_safe) && await exists(P.wt_env));
[...dlg().querySelectorAll('button')].filter(b => /Close|Done/.test(b.innerText))[0]?.click(); await sleep(400);

// Remaining screens: open and run read-only actions
await nav('Global caches');
await waitFor(() => /Re-measure/.test(body()) && !/Running ·/i.test(body()), 'caches', 120000);
check('Global caches screen loads', /Machine-wide caches/.test(body()), body().slice(0,200));
await nav('pnpm migration'); await sleep(300);
btn(/estimate|Estimate|Run|Check/).click();
await waitFor(() => !/Estimating|Hashing|Running/.test(body()) && /saved|save|project|npm/i.test(body()), 'migrate', 120000);
check('pnpm migration estimate runs', true);
await nav('Security'); await sleep(300);
btn(/scan|Scan/i) && [...document.querySelectorAll('main button')].filter(b => /scan/i.test(b.innerText)).pop().click();
await waitFor(() => /packages|finding|No malware|checked/i.test(body()), 'security', 120000);
check('Security scan runs', true);
await nav('Overview'); await sleep(300);
"""

READONLY = r"""
await waitFor(() => stat('Actually reclaimable'), 'overview');
val('ui_reclaimable', stat('Actually reclaimable')); val('ui_offered', stat('Offered by your policy')); val('ui_wt_safe', stat('Worktrees safe to remove'));
val('ui_disk_free', diskText()); val('ui_disk_used', (body().match(/\d+% used of [\d.]+ \w+/)||[])[0]);
val('ui_du_note', (body().match(/du reports [\d.]+ \w+/)||[])[0]);
await nav('Artifacts');
await waitFor(() => /offered ·/.test(body()), 'artifact list');
val('ui_artifact_footer', body().match(/\d+ offered · [\d.]+ \w+/)[0]);
const chips = [...document.querySelectorAll('button.rounded-full')].map(b => b.innerText.replace(/\s+/g,' '));
val('ui_chips', chips);
check('every kind filter has a name, not just a size', chips.every(c => /[A-Za-z_.]{3}/.test(c.replace(/[\d.]+ [KMGT]?B/, ''))), chips.join(' | '));
await nav('Worktrees');
await waitFor(() => /linked worktrees/.test(body()), 'worktrees');
val('ui_wt_header', body().match(/\d+ linked worktrees · \d+ safe/)[0]);
await nav('Global caches');
await waitFor(() => /Re-measure/.test(body()) && !/Running ·/i.test(body()), 'caches', 180000);
check('caches screen loads on real data', /Machine-wide caches/.test(body()));
await nav('Quarantine'); await sleep(500);
val('ui_quarantine', body().match(/\d+ batches · [\d.]+ \w+ held[^\n]*/)?.[0]);
await nav('Overview'); await sleep(300);
check('every real-data screen rendered without error', R.errors.length === 0, R.errors.join(' | '));
"""

def run(env, script):
    sp = SCRATCH/"script.js"; out = SCRATCH/"out.json"
    sp.write_text(COMMON+script+END)
    if out.exists(): out.unlink()
    p = subprocess.Popen([BIN], env=dict(env, HULLSPACE_E2E_SCRIPT=str(sp), HULLSPACE_E2E_OUT=str(out)), stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    try: p.wait(timeout=240)
    except subprocess.TimeoutExpired: p.kill(); print("APP TIMED OUT")
    if not out.exists():
        lg = Path(str(out)+".log")
        print("NO REPORT from the window. Progress so far:\n" + (lg.read_text() if lg.exists() else "(no log)"))
        print("App output:", p.stdout.read().decode()[-800:]); sys.exit(2)
    return json.loads(out.read_text())

def human(b):
    v=float(b); i=0; U=["B","KB","MB","GB","TB"]
    while v>=1000 and i<4: v/=1000; i+=1
    return f"{v:.1f} {U[i]}" if i else f"{int(b)} B"
def finder_free(p):
    js='ObjC.import("Foundation");var r=Ref();$.NSURL.fileURLWithPath("%s").getResourceValueForKeyError(r,$("NSURLVolumeAvailableCapacityForImportantUsageKey"),null);ObjC.unwrap(r[0])'%p
    return int(subprocess.run(["osascript","-l","JavaScript","-e",js],capture_output=True,text=True).stdout.strip())
def df_free(p): return int(subprocess.run(["df","-k",str(p)],capture_output=True,text=True).stdout.splitlines()[1].split()[3])*1024
def show(r):
    bad=[c for c in r["checks"] if not c["ok"]]
    for c in r["checks"]: print(("PASS " if c["ok"] else "FAIL ")+c["name"]+(f"   [{c['detail'][:300]}]" if not c["ok"] else ""))
    print("\nOn screen:"); [print(f"  {k}: {v}") for k,v in r["values"].items()]
    if r["errors"]: print("\nERRORS IN THE WINDOW:"); [print("  ",e[:400]) for e in r["errors"]]
    return bad, r["errors"]

if MODE=="readonly":
    real=Path.home()/".hullspace"
    before=sorted(p.name for p in (real/"quarantine").iterdir()) if (real/"quarantine").exists() else []
    r=run(dict(os.environ),READONLY); bad,errs=show(r)
    idx=json.loads((real/"index.json").read_text())
    # The app hides items removed since the scan, so compare with what still exists.
    A=[a for a in idx["artifacts"] if os.path.lexists(a["path"])]
    cli=subprocess.run([str(Path(__file__).resolve().parent.parent/"target/release/hullspace"),"clean"],capture_output=True,text=True).stdout
    offered=re.search(r"Offered: (\d+) items, ([\d.]+ \w+)",cli)
    wt=re.search(r"safe to remove \((\d+) worktrees\)",subprocess.run([str(Path(__file__).resolve().parent.parent/"target/release/hullspace"),"worktrees"],capture_output=True,text=True).stdout)
    print("\nUI vs independent sources:")
    cmp=[("reclaimable: UI vs index total",r["values"]["ui_reclaimable"],human(sum(a["size"]["reclaimable"] for a in A))),
         ("du total: UI vs index total",r["values"]["ui_du_note"].replace("du reports ",""),human(sum(a["size"]["allocated"] for a in A))),
         ("offered: UI vs CLI",r["values"]["ui_offered"],offered.group(2)),
         ("offered count+size: UI list vs CLI",r["values"]["ui_artifact_footer"],f"{offered.group(1)} offered · {offered.group(2)}"),
         ("worktrees safe: UI vs CLI",r["values"]["ui_wt_header"].split("· ")[1].split()[0],wt.group(1)),
         ("disk free: UI vs Finder",r["values"]["ui_disk_free"],human(finder_free(Path.home())))]
    fails=0
    for n,a,b in cmp:
        ok=a==b
        if n.startswith("disk"): ok=abs(float(a.split()[0])-float(b.split()[0]))<0.15
        fails+=not ok; print(("PASS " if ok else "FAIL ")+f"{n}: {a}  |  {b}")
    after=sorted(p.name for p in (real/"quarantine").iterdir()) if (real/"quarantine").exists() else []
    print(("PASS " if before==after else "FAIL ")+"your real quarantine unchanged"); fails+=before!=after
    sys.exit(1 if bad or errs or fails else 0)

# ---------- sandbox
H=SCRATCH/"home"; DEV=H/"dev"; REM=SCRATCH/"remotes"
DEV.mkdir(parents=True); REM.mkdir()
ENV=dict(os.environ,HOME=str(H),HULLSPACE_HOME=str(SCRATCH/"ds"),GIT_CONFIG_GLOBAL="/dev/null",GIT_CONFIG_NOSYSTEM="1",GIT_AUTHOR_NAME="t",GIT_AUTHOR_EMAIL="t@t",GIT_COMMITTER_NAME="t",GIT_COMMITTER_EMAIL="t@t",
         GIT_AUTHOR_DATE=f"@{int(OLD)} +0000",GIT_COMMITTER_DATE=f"@{int(OLD)} +0000")
def g(cwd,*a):
    r=subprocess.run(["git",*a],cwd=cwd,env=ENV,capture_output=True,text=True)
    if r.returncode: raise SystemExit(f"git {a}: {r.stderr}")
def blob(p,mb):
    p.parent.mkdir(parents=True,exist_ok=True); p.write_bytes(os.urandom(mb*MB))
def project(name,sub,mb,lock=True):
    p=DEV/name; p.mkdir(); (p/"package.json").write_text("{}")
    if lock: (p/"package-lock.json").write_text("{}")
    a=p/sub
    if sub==".next": blob(a/"cache/x",mb); (a/"BUILD_ID").write_text("x")
    else: blob(a/"left/index.js",mb); (a/".package-lock.json").write_text("{}")
    for x in [*a.rglob("*"),a,p/"package.json",p/"package-lock.json",p]:
        if x.exists(): os.utime(x,(OLD,OLD))
    return a
nx=project("p-next",".next",60); nm=project("p-nm","node_modules",30); prot=project("p-nolock","node_modules",5,lock=False)
up=REM/"repo"; up.mkdir(); g(up,"init","-q","-b","main"); (up/".gitignore").write_text(".env\n"); (up/"README").write_text("x"); g(up,"add","-A"); g(up,"commit","-qm","i")
main=DEV/"repo"; g(DEV,"clone","-q",str(up),str(main))
def wt(name):
    p=DEV/f"repo-{name}"; g(main,"worktree","add","-q","-b",name,str(p)); (p/f"{name}.txt").write_text("w"); g(p,"add","-A"); g(p,"commit","-qm",name)
    g(up,"fetch","-q",str(main),f"{name}:{name}"); g(main,"fetch","-q","origin"); return p
safe=wt("safeenv"); (safe/".env").write_text("S=1\n"); dirty=wt("dirty"); (dirty/"README").write_text("edit")
for r in (safe,dirty,main):
    d=r/".git"; meta=Path(d.read_text().split("gitdir:")[1].strip()) if d.is_file() else d
    for f in ("index","HEAD","logs/HEAD"):
        if (meta/f).exists(): os.utime(meta/f,(OLD,OLD))
P=dict(next=str(nx),nm=str(nm),next_pkg=str(nx.parent/"package.json"),next_blob=str(nx/"cache/x"),protected_nm=str(prot),wt_safe=str(safe),wt_env=str(safe/".env"),wt_dirty=str(dirty))
f0=df_free(H)
r=run(ENV,SANDBOX.replace("__PATHS__",json.dumps(P))); bad,errs=show(r)
print("\nUI numbers vs what the fixtures really contain (60 MB + 30 MB offered, 5 MB protected):")
ok=[("offered is 90 MiB (94.4 MB)",r["values"].get("ui_offered")==human(90*MB),r["values"].get("ui_offered")),
    ("reclaimable is 95 MiB (incl. protected)",r["values"].get("ui_reclaimable")==human(95*MB),r["values"].get("ui_reclaimable")),
    ("artifact footer agrees",r["values"].get("ui_artifact_footer")=="2 offered · "+human(90*MB),r["values"].get("ui_artifact_footer")),
    ("worktrees safe count: 1 of 2","1 / 2"==r["values"].get("ui_wt_safe"),r["values"].get("ui_wt_safe"))]
fails=0
for n,o,v in ok:
    fails+=not o; print(("PASS " if o else "FAIL ")+f"{n}: {v}")
print("disk free on screen:",r["values"].get("ui_disk_free_start"),"→ quarantined",r["values"].get("ui_disk_free_quarantined"))
if not bad and not errs and not fails:
    subprocess.run(["chmod","-R","u+w",str(SCRATCH)]); shutil.rmtree(SCRATCH,ignore_errors=True)
else: print("sandbox kept for debugging:",SCRATCH)
print(f"\n{sum(c['ok'] for c in r['checks'])}/{len(r['checks'])} window checks passed, {len(errs)} window errors")
sys.exit(1 if bad or errs or fails else 0)
