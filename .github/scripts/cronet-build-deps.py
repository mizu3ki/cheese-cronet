import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tomllib


def main():
    # Use the same package, feature selection, and host as cronet-native.sh.
    tree = subprocess.check_output(
        [
            "cargo", "+stable", "tree", "--locked", "-p", "cheese-cronet-sys", "--no-default-features",
            "--edges", "normal,build", "--prefix", "depth", "--no-dedupe", "--color", "never",
            "--format", "\t{p}\t{f}",
        ],
        encoding="utf-8",
    )
    with Path("Cargo.lock").open("rb") as lockfile:
        packages = {}
        for package in tomllib.load(lockfile)["package"]:
            packages.setdefault((package["name"], package["version"]), []).append(package)

    graph = []
    for line in tree.splitlines():
        depth, display, features = line.split("\t")
        name, version, *_ = display.split(" ", 2)
        version = version.removeprefix("v")
        features = sorted(filter(None, features.split(",")))
        if depth == "0":
            # The local root manifest and build sources are hashed by the workflow.
            graph.append([depth, name, version, features])
            continue

        matches = packages.get((name, version), [])
        if len(matches) != 1 or "source" not in matches[0]:
            # A path dependency can change without a lockfile change. Cargo tree's
            # display also cannot reliably distinguish all same-version sources.
            print(f"Skipping the bundle cache: cannot fingerprint {display}", file=sys.stderr)
            return
        package = matches[0]
        graph.append([depth, name, version, features, package["source"], package.get("checksum")])

    if not graph:
        raise RuntimeError("Cargo returned an empty Cronet dependency tree")
    fingerprint = hashlib.sha256(json.dumps(graph, separators=(",", ":")).encode()).hexdigest()
    print(fingerprint)


if __name__ == "__main__":
    main()
