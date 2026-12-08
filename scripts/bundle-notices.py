"""Combine the staged native notices with the locked Rust and actual Vite build inputs."""

import argparse
import json
import re
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FRONTEND = ROOT / "frontend"
LICENSES = ROOT / "scripts" / "licenses"
LICENSE_NAME = re.compile(r"^(licen[cs]e|copying|notice|copyright)([-_. ]|$)", re.I)


def read(path):
    return path.read_text(encoding="utf-8").strip()


def read_json(path):
    return json.loads(read(path))


def license_files(root):
    return sorted(
        path
        for path in root.iterdir()
        if path.is_file() and LICENSE_NAME.match(path.name)
    )


def cargo(*args):
    return subprocess.check_output(["cargo", *args], cwd=ROOT, text=True)


def entry(label, declared, source, paths=(), texts=()):
    texts = list(
        dict.fromkeys(
            text for text in [*texts, *(read(path) for path in paths)] if text
        )
    )
    if not declared or not texts:
        raise ValueError(f"{label}: missing licence identifier or text")
    return label, declared, source, texts


def rust_entries(target, fallbacks):
    # Tauri enables custom-protocol for production builds. cargo tree selects
    # the app's normal target units before metadata supplies their source paths.
    tree = cargo(
        "tree",
        "--locked",
        "-p",
        "raum",
        "--target",
        target,
        "--features",
        "custom-protocol",
        "--edges",
        "normal,no-proc-macro",
        "--prefix",
        "none",
        "--format",
        "{p}",
    )
    packages = json.loads(
        cargo(
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            target,
            "--features",
            "raum/custom-protocol",
        )
    )
    by_label = {f"{pkg['name']}@{pkg['version']}": pkg for pkg in packages["packages"]}
    labels = set()
    for line in tree.splitlines():
        name, version, *_ = line.split()
        labels.add(f"{name}@{version.removeprefix('v')}")

    entries = []
    for label in sorted(labels):
        pkg = by_label[label]
        if pkg["id"] in packages["workspace_members"]:
            continue
        root = Path(pkg["manifest_path"]).parent
        paths = license_files(root)
        if pkg["license_file"]:
            paths.append(root / pkg["license_file"])
        if pkg["name"] == "ring":
            # The crate redistributes code under notices below its root as well.
            paths.extend(license_files(root / "third_party" / "fiat"))
            paths.extend(license_files(root / "src" / "polyfill" / "once_cell"))
        if not paths:
            paths = fallbacks.get(label, [])
            if LICENSES / "objc2-LICENSE.md" in paths:
                paths = [*paths, LICENSES / "MIT.txt"]
        source = f"https://crates.io/crates/{pkg['name']}/{pkg['version']}"
        if pkg["repository"]:
            source += f" ({pkg['repository']})"
        if LICENSES / "MIT.txt" in paths and pkg.get("authors"):
            source += f". Authors: {', '.join(pkg['authors'])}"
        entries.append(
            entry(
                label,
                pkg["license"] or ("See licence file" if pkg["license_file"] else None),
                source,
                paths,
            )
        )
    if not entries:
        raise ValueError(f"Cargo reports no third-party runtime crates for {target}")
    return entries


def frontend_entries(report, fallbacks):
    entries = {}
    modules = read_json(report)
    if not modules:
        raise ValueError(f"{report}: Vite reports no bundled packages")
    package_names = {pkg["name"] for pkg in modules if pkg.get("identifier")}
    for pkg in modules:
        name, version = pkg["name"], pkg["version"]
        # Solid publishes internal manifests for these two exports. Vite sees
        # the subpackages at 0.0.0, with the licence at the solid-js root.
        if (
            name in {"solid-js/store", "solid-js/web"}
            and version == "0.0.0"
            and "solid-js" in package_names
        ):
            continue
        label = f"{name}@{version}"
        texts = [pkg["text"]] if pkg.get("text") else []
        entries[label] = entry(
            label,
            pkg.get("identifier"),
            f"https://www.npmjs.com/package/{name}/v/{version}",
            fallbacks.get(label, []) if not texts else [],
            texts,
        )

    # Vite's list covers chunk modules. CSS imports, generated runtime helpers
    # and assets copied into src/ need their own notices.
    for name in (
        "tailwindcss",
        "tw-animate-css",
        "vite",
        "rolldown",
        "@iconify-json/vscode-icons",
        "tm-themes",
    ):
        root = FRONTEND / "node_modules" / name
        pkg = read_json(root / "package.json")
        label = f"{name}@{pkg['version']}"
        paths = license_files(root) or fallbacks.get(label, [])
        if name == "tm-themes":
            # The packaged NOTICE also covers themes outside the curated catalog.
            paths = [
                root / "LICENSE",
                *sorted((FRONTEND / "src/themes/catalog/LICENSES").glob("*.txt")),
            ]
        entries[label] = entry(
            label,
            pkg.get("license"),
            f"https://www.npmjs.com/package/{name}/v/{pkg['version']}",
            paths,
        )

    revision = read(LICENSES / "JetBrainsMono.rev")
    entries["JetBrains Mono webfonts"] = entry(
        "JetBrains Mono webfonts",
        "OFL-1.1",
        f"https://github.com/JetBrains/JetBrainsMono/tree/{revision}/fonts/webfonts",
        [LICENSES / "JetBrainsMono-OFL.txt"],
    )
    return [entries[label] for label in sorted(entries)]


def render_section(title, entries):
    lines = [title, "=" * len(title), ""]
    texts = {}
    for label, declared, source, bodies in entries:
        refs = [str(texts.setdefault(body, len(texts) + 1)) for body in bodies]
        lines += [
            f"{label} — {declared}",
            f"Source: {source}",
            f"Licence texts: {', '.join(refs)}",
            "",
        ]
    lines.append("Licence texts")
    for body, number in texts.items():
        lines += ["", f"--- {number} ---", body]
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--target",
        required=True,
        choices=("aarch64-apple-darwin", "x86_64-apple-darwin"),
    )
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--frontend", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    try:
        fallback_data = read_json(LICENSES / "fallbacks.json")
        fallbacks = {
            ecosystem: {
                label: [LICENSES / filename]
                for filename, labels in files.items()
                for label in labels
            }
            for ecosystem, files in fallback_data.items()
        }
        native = read(args.native)
        if not native.startswith("THIRD-PARTY NOTICES\n"):
            raise ValueError(f"{args.native}: missing native notices")
        rust = rust_entries(args.target, fallbacks["cargo"])
        web = frontend_entries(args.frontend, fallbacks["npm"])
        sections = [
            "THIRD-PARTY NOTICES — raum.app\n\n" + native.partition("\n")[2],
            render_section(f"Rust crates ({args.target})", rust),
            render_section("Frontend packages and assets", web),
        ]
        with tempfile.NamedTemporaryFile(
            mode="w",
            encoding="utf-8",
            dir=args.out.parent,
            prefix=".notices-",
            delete=False,
        ) as output:
            output.write("\n\n".join(sections) + "\n")
        staged = Path(output.name)
        staged.chmod(0o644)
        staged.replace(args.out)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"bundle notices: {error}\n")
    print(
        f"bundle notices: {args.out} ({len(rust)} Rust crates, {len(web)} frontend packages and assets)"
    )


if __name__ == "__main__":
    main()
