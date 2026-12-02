"""Third-party notices for raum's native terminal library, from pinned sources.

Two steps, so the text can never drift from what is built:

  ghostty  run by build.sh after the Zig build. It reads every `zig build-lib`
           command of that build (zig build --verbose, in the build log), the
           built libghostty.a and the pinned sources, decides what ships,
           and writes THIRD-PARTY-NOTICES(.json) into the local package.
           It fails when anything the library compiles, any archive member or
           any embedded resource is not claimed by notices.json, when a
           licence file is missing, or when a committed licence text no
           longer matches its pinned upstream blob or source version.

  app      run by `task native:stage`. It adds what the Swift build brings
           (the packages pinned in native/RaumTerm/Package.resolved, checked
           out at exactly those revisions, and the fonts in the staged
           resource bundles) and writes the THIRD-PARTY-NOTICES that ships in
           raum.app/Contents/Resources.

Usage: python3 -I notices.py ghostty|app --help
"""

import argparse
import fnmatch
import hashlib
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile

LICENCE_NAMES = ("LICENSE", "LICENSE.md", "LICENSE.txt", "LICENCE", "COPYING")
FONT_SUFFIXES = (".woff2", ".woff", ".ttf", ".otf", ".ttc")
INCLUDE_FLAGS = ("-I", "-isystem", "-iquote", "-idirafter", "-iframework", "-F", "-L")
TOOL_FLAGS = ("--zig-lib-dir", "--global-cache-dir", "--cache-dir", "--libc")
SOURCE_SUFFIXES = (".c", ".cc", ".cpp", ".cxx", ".m", ".mm", ".s", ".S")
CHUNK = 256
MIN_EMBED = 64


class Fail(Exception):
    pass


def blob_sha(data):
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def read_bytes(path):
    with open(path, "rb") as f:
        return f.read()


def read_text(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read()


def under(path, root):
    return path == root or path.startswith(root.rstrip("/") + "/")


def read_pins(path):
    pins = {}
    for line in read_text(path).splitlines():
        m = re.match(r"^([A-Z0-9_]+)=(\S*)", line)
        if m:
            pins[m.group(1)] = m.group(2)
    return pins


# --------------------------------------------------------------------------
# ghostty step
# --------------------------------------------------------------------------

def zon_packages(ghostty, packages):
    """Map each fetched package directory (its Zig hash) to (name, url)."""
    entry = re.compile(
        r'\.(@"[^"]+"|\w+)\s*=\s*\.\{[^{}]*?\.url\s*=\s*"([^"]+)"[^{}]*?\.hash\s*=\s*"([^"]+)"',
        re.S,
    )
    zons = []
    for root, dirs, files in os.walk(ghostty):
        dirs[:] = [d for d in dirs if d not in ("zig-out", ".zig-cache", ".git")]
        if "build.zig.zon" in files:
            zons.append(os.path.join(root, "build.zig.zon"))
    for d in sorted(os.listdir(packages)):
        zon = os.path.join(packages, d, "build.zig.zon")
        if os.path.isfile(zon):
            zons.append(zon)
    found = {}
    for zon in zons:
        for name, url, digest in entry.findall(read_text(zon)):
            found.setdefault(digest, (name.strip('@"'), url))
    return found


def compile_commands(log):
    """Every `zig build-lib` command in the log, as argument lists."""
    commands = []
    for line in open(log, encoding="utf-8", errors="replace"):
        if " build-lib " not in line:
            continue
        try:
            args = shlex.split(line.strip())
        except ValueError as err:
            raise Fail(f"cannot parse a compile command in {log}: {err}")
        commands.append(args[args.index("build-lib") + 1:])
    return commands


def command_paths(args):
    """(path, kind, option) for every absolute path in one command.

    kind: source (a compiled file or a module root), include (a search
    path) or tool (Zig's own directories, the cache, libc.txt).
    """
    out = []
    prev = ""
    for a in args:
        if a.startswith("/"):
            if prev in INCLUDE_FLAGS:
                out.append((a, "include", prev))
            elif prev in TOOL_FLAGS:
                out.append((a, "tool", prev))
            else:
                out.append((a, "source", ""))
        else:
            m = re.match(r"^(-I|-isystem|-iquote|-idirafter|-iframework|-F|-L)(/.+)$", a)
            if m:
                out.append((m.group(2), "include", m.group(1)))
            m = re.match(r"^-M[^=]+=(/.+)$", a)
            if m:
                out.append((m.group(1), "source", "-M"))
            m = re.match(r"^-femit-[a-z-]+=(/.+)$", a)
            if m:
                out.append((m.group(1), "tool", "-femit"))
        prev = a
    return out


def arch_archives(lib, tmp):
    """Thin per-architecture copies of a (fat) archive and their members."""
    archs = subprocess.run(["lipo", "-archs", lib], check=True, capture_output=True, text=True)
    out = {}
    for arch in archs.stdout.split():
        thin = os.path.join(tmp, f"libghostty-{arch}.a")
        subprocess.run(["lipo", "-thin", arch, lib, "-output", thin], check=True)
        listing = subprocess.run(["ar", "t", thin], check=True, capture_output=True, text=True)
        members = {m for m in listing.stdout.split() if not m.startswith("__.SYMDEF")}
        out[arch] = (read_bytes(thin), members)
    return out


def embedded(data, blobs):
    """True if a chunk from the middle of `data` is in any of the archives."""
    if len(data) < MIN_EMBED:
        return False
    mid = len(data) // 2
    chunk = data[mid:mid + CHUNK]
    return any(chunk in blob for blob in blobs)


def files_under(root):
    for base, _, files in os.walk(root):
        for f in sorted(files):
            yield os.path.join(base, f)


def ghostty_step(a):
    manifest = json.loads(read_text(a.manifest))
    comps = {c["id"]: c for c in manifest["components"]}
    pins = read_pins(a.pins)
    norm = os.path.normpath
    commands = compile_commands(a.log)
    zig = a.zig
    if not zig:
        # The Zig the build ran: the parent of its lib dir (the official
        # tarball's layout, with LICENSE beside lib/).
        for args in commands:
            if "--zig-lib-dir" in args:
                zig = os.path.dirname(norm(args[args.index("--zig-lib-dir") + 1]))
                break
        if not zig:
            raise Fail(f"{a.log} names no --zig-lib-dir; was the build run with --verbose?")
    a.zig = zig
    ghostty, spm, zig, packages = norm(a.ghostty), norm(a.spm), norm(zig), norm(a.packages)
    global_cache = os.path.dirname(packages)
    ignore = [norm(p) for p in a.ignore] + ["/usr", "/System", "/Library/Developer", "/Applications"]
    zon = zon_packages(ghostty, packages)
    errors = []
    referenced = {os.path.basename(com["file"]) for c in comps.values() for com in c.get("committed", [])}
    for name in sorted(os.listdir(a.licenses)):
        if name not in referenced:
            errors.append(f"native/ghostty/licenses/{name} is used by no notices.json entry")

    def component_for(path):
        """Component id for a path, None for system and generated paths."""
        p = norm(path)
        if under(p, zig):
            return "zig", zig
        if under(p, packages):
            pkg = os.path.relpath(p, packages).split("/")[0]
            if pkg not in zon:
                raise Fail(f"{p}: package {pkg} is in no build.zig.zon")
            name = zon[pkg][0]
            hit = [c for c in comps.values() if c["root"] == f"package:{name}"]
            if not hit:
                raise Fail(f"the build compiles Zig package '{name}' ({zon[pkg][1]}), which "
                           f"native/ghostty/notices.json does not list; add it with its licence")
            return hit[0]["id"], os.path.join(packages, pkg)
        if under(p, os.path.join(spm, "build")) or "/build/xcode-sdk-overlay/" in p + "/":
            return None, None  # libghostty-spm's SDK overlay: the system SDK
        if under(p, spm):
            return "libghostty-spm", spm
        if under(p, ghostty):
            rel = os.path.relpath(p, ghostty)
            best = None
            for c in comps.values():
                for prefix in c.get("match", []):
                    if (rel + "/").startswith(prefix) or rel.startswith(prefix):
                        if best is None or len(prefix) > len(best[1]):
                            best = (c["id"], prefix)
            if best is None:
                raise Fail(f"the build compiles {rel} from Ghostty's tree, which no entry in "
                           f"native/ghostty/notices.json claims")
            return best[0], ghostty
        if under(p, global_cache) or any(under(p, i) for i in ignore):
            return None, None
        raise Fail(f"the build uses {p}, which is neither a pinned source nor a system path")

    ghostty_libs =[c for c in commands if "--name" in c and c[c.index("--name") + 1] == "ghostty"]
    targets = {c[c.index("-target") + 1].split(".")[0] for c in ghostty_libs if "-target" in c}
    if targets != {"aarch64-macos", "x86_64-macos"}:
        raise Fail(f"{a.log} must hold the verbose `zig build-lib --name ghostty` commands of both "
                   f"architectures (found {sorted(targets) or 'none'}); was the build run with --verbose?")

    refs = {}         # component id -> set of kinds
    dirs = {}         # component id -> set of root dirs
    objects = {}      # object file name -> set of component ids
    for args in commands:
        for path, kind, _ in command_paths(args):
            if kind == "tool":
                if under(norm(path), zig):
                    refs.setdefault("zig", set()).add("tool")
                continue
            cid, root = component_for(path)
            if cid is None:
                continue
            refs.setdefault(cid, set()).add(kind)
            dirs.setdefault(cid, set()).add(root)
            if kind == "source" and path.endswith(SOURCE_SUFFIXES):
                objects.setdefault(os.path.splitext(os.path.basename(path))[0] + ".o", set()).add(cid)

    member_owner = {}
    for c in comps.values():
        for m in c.get("members", []):
            member_owner[m] = c["id"]

    with tempfile.TemporaryDirectory() as tmp:
        archives = arch_archives(a.archive, tmp)
    blobs = [blob for blob, _ in archives.values()]
    shipped_by_member = set()
    for arch, (_, members) in archives.items():
        for m in sorted(members):
            if m in member_owner:
                shipped_by_member.add(member_owner[m])
            elif m in objects:
                shipped_by_member.update(objects[m])
            else:
                errors.append(f"libghostty.a ({arch}) member {m} comes from no source the build "
                              f"compiled and no notices.json entry claims it")
        for c in comps.values():
            for m in c.get("members", []):
                if m not in members:
                    errors.append(f"notices.json expects member {m} ({c['id']}) in libghostty.a ({arch})")

    # Resources embedded from Ghostty's tree must each be claimed.
    claimed_files = {}
    for c in comps.values():
        for f in c.get("embedded_files", []):
            claimed_files[f] = c["id"]
    embedded_ids = set()
    for rdir in manifest.get("resource_dirs", []):
        for path in files_under(os.path.join(ghostty, rdir)):
            rel = os.path.relpath(path, ghostty)
            if embedded(read_bytes(path), blobs):
                if rel not in claimed_files:
                    errors.append(f"libghostty.a embeds {rel}, which no notices.json entry claims")
                else:
                    embedded_ids.add(claimed_files[rel])

    def package_dirs(c):
        name = c["root"].split(":", 1)[1]
        return {os.path.join(packages, d) for d, (n, _) in zon.items()
                if n == name and os.path.isdir(os.path.join(packages, d))}

    result = []
    for c in manifest["components"]:
        cid = c["id"]
        root = c["root"]
        kinds = refs.get(cid, set())
        if root in ("zig", "spm"):
            shipped, why = True, "always part of the library"
        elif c.get("data"):
            if root.startswith("package:"):
                found = any(embedded(read_bytes(f), blobs)
                            for d in package_dirs(c) for f in files_under(d))
            else:
                found = cid in embedded_ids
            shipped, why = found, ("embedded in libghostty.a" if found else
                                   "none of its files is embedded in libghostty.a")
        else:
            used = bool(kinds - {"tool"}) or cid in shipped_by_member
            shipped, why = used, ("compiled into libghostty.a" if used else "not used by this build")
        if c.get("shipped") is False:
            if c.get("data") and shipped:
                errors.append(f"notices.json says {cid} does not ship, but libghostty.a embeds it")
            elif not c.get("data") and (kinds - {"include", "tool"} or cid in shipped_by_member):
                errors.append(f"notices.json says {cid} does not ship, but the build compiles it")
            shipped, why = False, c.get("reason", "")
        need_texts = shipped or c.get("raumterm_fonts")
        entry = {k: c[k] for k in ("id", "title", "spdx", "used_for", "note", "raumterm_fonts")
                 if k in c}
        entry["shipped"], entry["why"] = shipped, why
        if need_texts:
            try:
                entry.update(licence_texts(c, a, ghostty, spm, zig, package_dirs, dirs, zon, pins))
            except Fail as err:
                errors.append(str(err))
        result.append(entry)

    if errors:
        raise Fail("\n".join(errors))
    doc = {
        "raum": manifest["raum"],
        "pins": {k: pins[k] for k in ("GHOSTTY_VERSION", "GHOSTTY_COMMIT", "LIBGHOSTTY_SPM_VERSION",
                                      "LIBGHOSTTY_SPM_COMMIT", "ZIG_VERSION")},
        "components": result,
    }
    with open(a.out_json, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=1, ensure_ascii=False)
    with open(a.out_text, "w", encoding="utf-8") as f:
        f.write(render(doc, [c for c in result if c["shipped"]], scope="ghostty"))
    shipped = [c["id"] for c in result if c["shipped"]]
    print(f"notices: {len(shipped)} components ship: {', '.join(shipped)}")


def licence_texts(c, a, ghostty, spm, zig, package_dirs, dirs, zon, pins):
    root = c["root"]
    if root == "ghostty":
        roots = [ghostty]
        source = f"{pins['GHOSTTY_REPO']} at commit {pins['GHOSTTY_COMMIT']}"
        if c["id"] != "ghostty":
            where = ", ".join(c.get("match", []) or c.get("embedded_files", []))
            source = f"vendored in Ghostty ({where}), {source}"
    elif root == "spm":
        roots = [spm]
        source = f"{pins['LIBGHOSTTY_SPM_REPO']} at commit {pins['LIBGHOSTTY_SPM_COMMIT']}"
    elif root == "zig":
        roots = [zig]
        source = f"https://ziglang.org/download/{pins['ZIG_VERSION']}/ (Zig {pins['ZIG_VERSION']})"
    else:
        packages = os.path.normpath(a.packages)
        roots = sorted(r for r in dirs.get(c["id"], set()) if os.path.dirname(r) == packages)
        roots = roots or sorted(package_dirs(c))
        if not roots:
            raise Fail(f"{c['id']}: none of its package directories is in the Zig cache")
        urls = sorted({zon[os.path.basename(r)][1] for r in roots})
        hashes = sorted(os.path.basename(r) for r in roots)
        source = "; ".join(urls) + " (Zig package hash " + ", ".join(hashes) + ")"
    texts = []
    seen = set()

    def add(label, body):
        if body not in seen:
            seen.add(body)
            texts.append({"label": label, "text": body})

    for rel in c.get("licence_files", []):
        hits = [os.path.join(r, rel) for r in roots if os.path.isfile(os.path.join(r, rel))]
        if not hits and not c.get("licence_files_any"):
            raise Fail(f"{c['id']}: licence file {rel} is missing from {', '.join(roots)}")
        for h in hits:
            add(rel, read_text(h))
    if c.get("licence_files_any"):
        for r in roots:
            if not any(os.path.isfile(os.path.join(r, rel)) for rel in c["licence_files"]):
                raise Fail(f"{c['id']}: {r} has none of {', '.join(c['licence_files'])}")
    for com in c.get("committed", []):
        path = os.path.join(a.licenses, os.path.basename(com["file"]))
        if not os.path.isfile(path):
            raise Fail(f"{c['id']}: committed licence {com['file']} is missing")
        data = read_bytes(path)
        if blob_sha(data) != com["blob"]:
            raise Fail(f"{c['id']}: {com['file']} is not the pinned upstream text "
                       f"(git blob {blob_sha(data)}, expected {com['blob']})")
        add(f"{os.path.basename(com['file'])} — from {com['from']}", data.decode("utf-8", "replace"))
    anchor = c.get("anchor")
    if anchor:
        ok = any(os.path.isfile(os.path.join(r, anchor["file"]))
                 and blob_sha(read_bytes(os.path.join(r, anchor["file"]))) == anchor["blob"]
                 for r in roots)
        if not ok:
            raise Fail(f"{c['id']}: {anchor['file']} is not the version the committed licence texts "
                       f"belong to; check the new version's licence and update notices.json")
    if not texts:
        raise Fail(f"{c['id']}: no licence text")
    out = {"source": source, "texts": texts}
    credit = c.get("credit")
    if credit:
        year = None
        for r in roots:
            p = os.path.join(r, credit["file"])
            if os.path.isfile(p):
                m = re.search(credit["regex"], read_text(p))
                if m:
                    year = m.group(1)
        if not year:
            raise Fail(f"{c['id']}: cannot read the credit year from {credit['file']}")
        out["credit"] = credit["text"].format(year=year)
    return out


# --------------------------------------------------------------------------
# app step
# --------------------------------------------------------------------------

def app_step(a):
    doc = json.loads(read_text(a.ghostty_json))
    comps = [c for c in doc["components"] if c["shipped"]]
    ids = {c["id"] for c in comps}
    errors = []

    for bundle in a.bundle:
        for path in files_under(bundle):
            name = os.path.basename(path)
            if not name.endswith(FONT_SUFFIXES):
                continue
            owner = [c for c in doc["components"]
                     if any(fnmatch.fnmatch(name, g) for g in c.get("raumterm_fonts", []))]
            if not owner:
                errors.append(f"{os.path.relpath(path, os.path.dirname(bundle))}: a font with no "
                              f"licence entry (raumterm_fonts in native/ghostty/notices.json)")
            elif owner[0]["id"] not in ids:
                ids.add(owner[0]["id"])
                comps.append(owner[0])

    resolved = json.loads(read_text(a.resolved))
    for pin in resolved.get("pins", []):
        state = pin.get("state", {})
        name = os.path.basename(pin["location"].rstrip("/"))
        name = name[:-4] if name.endswith(".git") else name
        checkout = os.path.join(a.checkouts, name)
        if not os.path.isdir(checkout):
            errors.append(f"Swift package {pin['identity']}: no checkout at {checkout}")
            continue
        head = subprocess.run(["git", "-C", checkout, "rev-parse", "HEAD"],
                              capture_output=True, text=True).stdout.strip()
        if head != state.get("revision"):
            errors.append(f"Swift package {pin['identity']}: checkout is at {head or '?'}, "
                          f"Package.resolved pins {state.get('revision')}")
            continue
        lic = [n for n in LICENCE_NAMES if os.path.isfile(os.path.join(checkout, n))]
        if not lic:
            errors.append(f"Swift package {pin['identity']}: no licence file in {checkout}")
            continue
        body = read_text(os.path.join(checkout, lic[0]))
        spdx = "MIT" if re.match(r"\s*(The )?MIT License", body) else "see the licence text"
        comps.append({
            "id": f"swift:{pin['identity']}",
            "title": f"{name} {state.get('version', '')}".strip(),
            "spdx": spdx,
            "used_for": "a Swift package of libghostty-spm, compiled into libRaumTerm.dylib",
            "source": f"{pin['location']} at revision {state.get('revision')}",
            "texts": [{"label": lic[0], "text": body}],
            "shipped": True,
        })

    if errors:
        raise Fail("\n".join(errors))
    with open(a.out, "w", encoding="utf-8") as f:
        f.write(render(doc, comps, scope="app"))
    print(f"notices: {a.out} ({len(comps)} components)")


# --------------------------------------------------------------------------

def render(doc, comps, scope):
    pins, raum = doc["pins"], doc["raum"]
    lines = [
        "THIRD-PARTY NOTICES",
        "raum native terminal library: libRaumTerm.dylib and its resource bundles",
        "",
        f"raum is licensed under the {raum['licence']} licence; its source is at {raum['source']}.",
        "raum.app's native terminal library (Contents/Frameworks/libRaumTerm.dylib)",
        "and its resource bundles (Contents/Resources/*.bundle) contain the",
        "third-party software listed below, each under its own licence. It is",
        f"built from source: Ghostty {pins['GHOSTTY_VERSION']} (commit {pins['GHOSTTY_COMMIT']}) with",
        f"libghostty-spm {pins['LIBGHOSTTY_SPM_VERSION']} (commit {pins['LIBGHOSTTY_SPM_COMMIT']}) and Zig {pins['ZIG_VERSION']}.",
        "",
        "This file is generated by native/ghostty/notices.py from the licence files",
        "in those pinned sources; do not edit it by hand.",
    ]
    if scope == "ghostty":
        lines += ["", "(This is the part for Ghostty's library; `task native:stage` adds the",
                  "Swift packages and resource fonts for the copy that ships.)"]
    lines += ["", "Contents", ""]
    for i, c in enumerate(comps, 1):
        lines.append(f"  {i:2}. {c['title']} — {c['spdx']}")
    for i, c in enumerate(comps, 1):
        lines += ["", "=" * 78, f"{i}. {c['title']}", "=" * 78, ""]
        lines.append(f"Licence: {c['spdx']}")
        if c.get("used_for"):
            lines.append(f"Used for: {c['used_for']}")
        if c.get("source"):
            lines.append(f"Source: {c['source']}")
        if c.get("note"):
            lines.append(f"Note: {c['note']}")
        if c.get("credit"):
            lines += ["", c["credit"]]
        for t in c["texts"]:
            lines += ["", f"--- {t['label']} ---", "", t["text"].rstrip("\n")]
    return "\n".join(lines) + "\n"


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = p.add_subparsers(dest="step", required=True)
    g = sub.add_parser("ghostty", help="after the Zig build (build.sh)")
    g.add_argument("--manifest", required=True)
    g.add_argument("--licenses", required=True, help="native/ghostty/licenses")
    g.add_argument("--pins", required=True)
    g.add_argument("--log", required=True, help="build log with the --verbose zig commands")
    g.add_argument("--archive", required=True, help="the built libghostty.a")
    g.add_argument("--ghostty", required=True)
    g.add_argument("--spm", required=True)
    g.add_argument("--zig", help="the Zig installation (default: the parent of the log's --zig-lib-dir)")
    g.add_argument("--packages", required=True, help="the Zig global cache's p/ directory")
    g.add_argument("--ignore", action="append", default=[], help="generated or system paths")
    g.add_argument("--out-json", required=True)
    g.add_argument("--out-text", required=True)
    s = sub.add_parser("app", help="when staging the library (native:stage)")
    s.add_argument("--ghostty-json", required=True)
    s.add_argument("--resolved", required=True, help="native/RaumTerm/Package.resolved")
    s.add_argument("--checkouts", required=True, help="SwiftPM's checkouts directory of that build")
    s.add_argument("--bundle", action="append", default=[], help="a staged resource bundle")
    s.add_argument("--out", required=True)
    a = p.parse_args()
    try:
        ghostty_step(a) if a.step == "ghostty" else app_step(a)
    except Fail as err:
        print(f"notices: {err}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
