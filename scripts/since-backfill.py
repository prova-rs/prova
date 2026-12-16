"""One-time backfill: the first prova release each stub name shipped in.

Stub history is exact for functions from v0.30.13, when a test bound the stubs to the runtime.
Before it, stubs lagged, so a function first stubbed at or before v0.30.13 is bisected against
the released macOS binaries: the first release whose runtime has it. Classes, methods and fields
keep their stub date. Prints one row per name, then the binaries read (tag, tarball sha256).

Then writes library/since.toml keyed as `prova introspect` names each entry (a key list, one per
line: the help parser's entry names and `<Class>.<field>` paths; `since_rows_match_the_stubs` in
help.rs prints the ones a table lacks). Grades: `[since]` is exact (a function bisected or first
stubbed after v0.30.13, or a field stubbed after it, when options began to be enforced from the
stubs); `[stubbed]` is the first release whose stubs carried it, so it may have worked earlier
(methods, classes, and fields stubbed at or before v0.30.13).

usage: since-backfill.py <repo> <cache-dir> <out.json> <keys.txt> <since.toml>
"""
import hashlib, json, os, re, subprocess, sys, tarfile, tempfile

REPO, CACHE, OUT, KEYS, TOML = sys.argv[1:6]
BOUND = "v0.30.13"

def git(*a):
    return subprocess.run(["git", "-C", REPO, *a], capture_output=True, text=True, check=True).stdout

def vkey(t):
    return [int(x) for x in t.lstrip("v").split(".")]

TAGS = git("tag", "-l", "v*", "--sort=v:refname").split()
FN = re.compile(r"^\s*function\s+([A-Za-z_][\w.:]*)\s*\(")
CLS = re.compile(r"^---@class\s+([\w.]+)")
FLD = re.compile(r"^---@field\s+([A-Za-z_]\w*)\??\s")

def stub_names(ref):
    kinds = {}
    for f in git("ls-tree", "--name-only", ref, "library/").split():
        if not f.endswith(".lua"):
            continue
        cur = None
        for line in git("show", f"{ref}:{f}").splitlines():
            if m := CLS.match(line):
                cur = m.group(1); kinds[cur] = "class"; continue
            if (m := FLD.match(line)) and cur:
                kinds[f"{cur}.{m.group(1)}"] = "field"; continue
            if m := FN.match(line):
                n = m.group(1); kinds[n] = "method" if ":" in n else "function"; cur = None
            elif not line.startswith("---"):
                cur = None
    return kinds

now = stub_names("HEAD")
first = {}
for t in TAGS:
    for n in stub_names(t):
        first.setdefault(n, t)

read = {}
def binary(tag):
    d = os.path.join(CACHE, tag)
    tgz = os.path.join(d, f"prova-{tag}-macos-arm64.tar.gz")
    if not os.path.exists(tgz):
        os.makedirs(d, exist_ok=True)
        r = subprocess.run(["gh", "release", "download", tag, "-R", "prova-rs/prova", "-p",
                            f"prova-{tag}-macos-arm64.tar.gz", "-D", d, "--clobber"], capture_output=True, text=True)
        if r.returncode != 0:
            return None
        with tarfile.open(tgz) as tf:
            tf.extractall(d, filter="data")
    read[tag] = hashlib.sha256(open(tgz, "rb").read()).hexdigest()
    for root, _, files in os.walk(d):
        if "prova" in files:
            p = os.path.join(root, "prova"); os.chmod(p, 0o755); return p
    return None

PROBE = r'''
local names = { %s }
local function get(path)
  local head, v = path:match("^([^.]+)"), nil
  v = rawget(_G, head)
  if v == nil then local ok, m = pcall(require, "prova." .. head); if ok then v = m end end
  for part in path:gmatch("%%.([^.]+)") do
    if type(v) ~= "table" then return nil end
    v = v[part]
  end
  return v
end
for _, n in ipairs(names) do
  local ok, v = pcall(get, n)
  print("PROBE " .. n .. " " .. (ok and type(v) or "error"))
end
prova.test("probe", function() end)
'''

probes = {}
def has(tag, names):
    """{name: bool} for names at tag; None when tag has no binary."""
    want = [n for n in names if (tag, n) not in probes]
    if want:
        b = binary(tag)
        if b is None:
            return None
        with tempfile.TemporaryDirectory() as d:
            f = os.path.join(d, "probe_test.lua")
            open(f, "w").write(PROBE % ", ".join(json.dumps(n) for n in want))
            r = subprocess.run([b, f], cwd=d, capture_output=True, text=True, timeout=120,
                               env={**os.environ, "XDG_CONFIG_HOME": d, "XDG_CACHE_HOME": d, "NO_COLOR": "1"})
        seen = dict(l.split(" ")[1:3] for l in r.stdout.splitlines() if l.startswith("PROBE "))
        for n in want:
            probes[(tag, n)] = seen.get(n) == "function"
    return {n: probes[(tag, n)] for n in names}

early = [t for t in TAGS if vkey(t) <= vkey(BOUND)]
todo = sorted(n for n, k in now.items() if k == "function" and n in first and vkey(first[n]) <= vkey(BOUND))
# Bisect all names together: [lo, hi] index range into `early` holding the first tag that has it.
rng = {n: [0, early.index(first[n])] for n in todo}
while any(lo < hi for lo, hi in rng.values()):
    by_mid = {}
    for n, (lo, hi) in rng.items():
        if lo < hi:
            by_mid.setdefault((lo + hi) // 2, []).append(n)
    for mid, names in sorted(by_mid.items()):
        m, got = mid, None
        while got is None and m <= max(rng[n][1] for n in names):
            got = has(early[m], names)
            if got is None:
                m += 1  # no binary at this tag: try the next one up
        for n in names:
            lo, hi = rng[n]
            if got is None or got[n]:
                rng[n] = [lo, min(m, hi)] if got else [lo, hi]
                if got is None:
                    rng[n] = [hi, hi]
            else:
                rng[n] = [m + 1, hi]

rows = {}
for n, k in sorted(now.items()):
    if n in rng:
        rows[n] = {"since": early[rng[n][0]].lstrip("v"), "how": "runtime"}
    elif n in first:
        rows[n] = {"since": first[n].lstrip("v"), "how": "stubs"}
    else:
        rows[n] = {"since": "next", "how": "unreleased"}
json.dump({"rows": rows, "binaries": dict(sorted(read.items(), key=lambda kv: vkey(kv[0])))}, open(OUT, "w"), indent=1)
moved = sum(1 for n in rng if early[rng[n][0]] != first[n])
print(f"{len(rows)} names; {len(rng)} bisected, {moved} earlier than their stub; {len(read)} binaries read")

def raw_of(key):
    for cand in (key, key.removeprefix("prova."), key.split("<")[0]):
        if cand in rows:
            return cand
    return None

exact, stubbed, missing = {}, {}, []
for key in sorted(set(k.strip().rstrip("?") for k in open(KEYS) if k.strip())):
    raw = raw_of(key)
    if raw is None:
        missing.append(key); continue
    row, kind = rows[raw], now[raw]
    late = row["since"] == "next" or vkey(row["since"]) > vkey(BOUND)
    if row["how"] == "runtime" or (late and kind in ("function", "field")) or row["since"] == "next":
        exact[key] = row["since"]
    else:
        stubbed[key] = row["since"]
if missing:
    sys.exit(f"no stub history for: {missing}")
def table(d):
    return "\n".join(f'"{k}" = "{v}"' for k, v in sorted(d.items()))
read_rows = "\n".join(f"# {t} prova-{t}-macos-arm64.tar.gz sha256 {h}" for t, h in sorted(read.items(), key=lambda kv: vkey(kv[0])))
open(TOML, "w").write(f"""# The first prova release each API shipped in, keyed as `prova introspect` names it: a function or
# method by its path, a class by its name, a field as `<Class>.<field>`. `prova introspect` shows it, and
# a package's `[requires] prova` floor is the highest of these among the APIs it calls.
#
# A new API's row is "next"; prepare-release writes the version it tags in the same commit, and a
# release build refuses a "next" row. help.rs holds this table to the stubs in both directions.
# Rows before 0.30.33 came from scripts/since-backfill.py; the binaries it read are listed at the end.

# Exact: the first release that had it.
[since]
{{table(exact)}}

# Stubbed: the first release whose stubs carried it. It may have worked earlier: before 0.30.13 nothing
# held the stubs to the runtime, and methods and classes never were.
[stubbed]
{{table(stubbed)}}

# Binaries the backfill bisected against:
{{read_rows}}
""".replace("{table(exact)}", table(exact)).replace("{table(stubbed)}", table(stubbed)).replace("{read_rows}", read_rows))
print(f"wrote {TOML}: {len(exact)} exact, {len(stubbed)} stubbed")
