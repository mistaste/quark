#!/usr/bin/env python3
"""Offline lock/resolver inventory; not a linked SBOM or license review."""
import argparse
import hashlib
import json
import re
import subprocess
import sys
import tomllib
from collections import defaultdict
from pathlib import Path

HEX40 = re.compile(r"[0-9a-f]{40}\Z")
HEX64 = re.compile(r"[0-9a-f]{64}\Z")
TOKEN = re.compile(r"[A-Za-z0-9_.+\-]{1,128}\Z")
LICENSE = re.compile(r"[A-Za-z0-9.() +\-/]{1,256}\Z")
CRATES_IO = {
    "registry+https://github.com/rust-lang/crates.io-index",
    "registry+https://index.crates.io/",
    "sparse+https://index.crates.io/",
}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def git(repo, *args):
    # No network commands. Suppress stderr: private paths are not report data.
    result = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, check=False)
    if result.returncode != 0:
        raise ValueError("Git revision or checkout verification failed")
    return result.stdout


def checkout(repo):
    if git(repo, "status", "--porcelain", "--untracked-files=no"):
        raise ValueError("Tracked checkout is not clean; commit or use a clean checkout")
    commit = git(repo, "rev-parse", "HEAD^{commit}").decode("ascii").strip()
    tree = git(repo, "rev-parse", "HEAD^{tree}").decode("ascii").strip()
    lock = git(repo, "show", "HEAD:Cargo.lock")
    if not HEX40.fullmatch(commit) or not HEX40.fullmatch(tree):
        raise ValueError("Expected Git SHA-1 commit and tree IDs")
    # Hash the canonical tracked Git blob, not OS checkout line endings.
    if git(repo, "rev-parse", "HEAD").decode("ascii").strip() != commit:
        raise ValueError("Checkout changed during inventory")
    if git(repo, "status", "--porcelain", "--untracked-files=no"):
        raise ValueError("Tracked checkout changed during inventory")
    return commit, tree, lock


def key(package):
    name, version, source = package.get("name"), package.get("version"), package.get("source")
    if not all(isinstance(v, str) and TOKEN.fullmatch(v) for v in (name, version)):
        raise ValueError("Invalid package name or version in input")
    if source is not None and not isinstance(source, str):
        raise ValueError("Invalid package source in input")
    return name, version, source


def source_category(source):
    if source is None:
        return "workspace_or_path", None
    if source in CRATES_IO:
        return "crates.io_registry", "https://crates.io/"
    # Never emit a non-allowlisted source URL, query, credential or local path.
    if source.startswith(("registry+", "sparse+")):
        return "other_registry_redacted", None
    if source.startswith("git+"):
        return "git_source_redacted", None
    return "other_source_redacted", None


def license_declaration(package):
    value = package.get("license")
    if value is None or value == "":
        return None, "declaration_missing"
    # Allow ordinary SPDX/legacy Cargo expressions, not arbitrary paths/URLs.
    # Do not claim syntax validity or choose among licensing alternatives.
    if (not isinstance(value, str) or not LICENSE.fullmatch(value)
            or ("/" in value and value not in {"MIT/Apache-2.0", "Unlicense/MIT"})):
        return None, "unexpected_declaration_redacted"
    return value, "declared_unreviewed"


def closure(seeds, edges, kinds):
    seen = set(seeds)
    todo = list(seeds)
    while todo:
        parent = todo.pop()
        for child, edge_kind in edges.get(parent, []):
            if edge_kind in kinds and child not in seen:
                todo.append(child)
                seen.add(child)
    return seen


def inventory(lock_bytes, commit, tree, metadata_bytes=None, target=None, roots=(), tree_receipts=()):
    if not HEX40.fullmatch(commit) or not HEX40.fullmatch(tree):
        raise ValueError("Invalid source commit or tree ID")
    lock = tomllib.loads(lock_bytes.decode("utf-8"))
    packages = lock.get("package", [])
    if not isinstance(packages, list) or not packages:
        raise ValueError("Missing lock package records")
    packages = sorted(packages, key=lambda p: (key(p)[0], key(p)[1], key(p)[2] or ""))
    by_key = {}
    components = []
    for number, package in enumerate(packages, 1):
        identity = key(package)
        if identity in by_key:
            raise ValueError("Duplicate lock package identity")
        name, version, source = identity
        category, public_source = source_category(source)
        checksum = package.get("checksum")
        valid_checksum = isinstance(checksum, str) and bool(HEX64.fullmatch(checksum))
        component = {
            "id": f"pkg-{number:04d}", "name": name, "version": version,
            "source_category": category, "public_source": public_source,
            "lock_checksum_sha256": checksum if valid_checksum else None,
            "checksum_status": "declared" if valid_checksum else "not_declared_or_invalid",
            "declared_license_expression": None, "license_state": "metadata_unavailable",
            "license_file_declared": None,
        }
        components.append(component)
        by_key[identity] = component

    result = {
        "schema": "quark-dependency-inventory-v1",
        "classification": "lock_and_resolver_evidence_only_not_linked_sbom_or_license_clearance",
        "source_commit": commit, "source_tree": tree, "tracked_lock_sha256": digest(lock_bytes),
        "lock_package_count": len(components), "lock_components": components,
        "target_metadata": None, "tree_capture_receipts": list(tree_receipts),
    }
    if metadata_bytes is None:
        if target or roots:
            raise ValueError("Target and roots require metadata")
        return result
    if not isinstance(target, str) or not TOKEN.fullmatch(target) or not roots:
        raise ValueError("Metadata needs a declared target and at least one workspace root")
    if any(not TOKEN.fullmatch(root) for root in roots) or len(set(roots)) != len(roots):
        raise ValueError("Invalid or duplicate workspace root name")
    metadata = json.loads(metadata_bytes)
    resolve = metadata.get("resolve")
    if not isinstance(resolve, dict) or not isinstance(resolve.get("nodes"), list):
        raise ValueError("Metadata must include the resolved graph (not --no-deps)")
    matches = defaultdict(list)
    ids = {}
    id_to_component = {}
    for package in metadata.get("packages", []):
        ident = key(package)
        package_id = package.get("id")
        if not isinstance(package_id, str) or package_id in ids:
            raise ValueError("Missing or duplicate metadata package ID")
        ids[package_id] = package
        component = by_key.get(ident)
        if component is not None:
            matches[component["id"]].append(package_id)
    ambiguous = set()
    for component in components:
        found = matches.get(component["id"], [])
        if len(found) > 1:
            component["license_state"] = "ambiguous_metadata_identity"
            ambiguous.update(found)
        elif len(found) == 1:
            package_id = found[0]
            package = ids[package_id]
            id_to_component[package_id] = component["id"]
            declaration, state = license_declaration(package)
            component["declared_license_expression"] = declaration
            component["license_state"] = state
            component["license_file_declared"] = bool(package.get("license_file"))
        else:
            component["license_state"] = "not_in_supplied_target_metadata"

    edges = defaultdict(list)
    resolved = set()
    unknown_edges = 0
    for node in resolve["nodes"]:
        parent = node.get("id")
        if not isinstance(parent, str) or parent in resolved:
            raise ValueError("Invalid or duplicate resolver node")
        resolved.add(parent)
        if not isinstance(node.get("deps"), list):
            raise ValueError("Resolver nodes must include structured dependency edges")
        for dep in node["deps"]:
            child = dep.get("pkg")
            kinds = dep.get("dep_kinds", [])
            if not isinstance(child, str) or not kinds:
                unknown_edges += 1
                continue
            for kind in kinds:
                # The caller supplies target-filtered metadata; cfg evaluation
                # is not reproduced here. We never emit raw target expressions.
                edge_kind = kind.get("kind")
                if edge_kind is None:
                    edge_kind = "normal"
                if edge_kind not in {"normal", "build", "dev"}:
                    unknown_edges += 1
                    continue
                edges[parent].append((child, edge_kind))
    workspace = set(metadata.get("workspace_members", []))
    graph_rows = []

    def references(package_ids):
        mapped = sorted({id_to_component[p] for p in package_ids if p in id_to_component})
        return {"component_ids": mapped, "unmatched_or_ambiguous_count": len(package_ids - id_to_component.keys())}

    for root in roots:
        candidates = [p for p in workspace if p in ids and ids[p]["name"] == root and p in resolved]
        if len(candidates) != 1:
            raise ValueError("Workspace root is missing or ambiguous in target resolver")
        start = candidates[0]
        normal = closure({start}, edges, {"normal"})
        build_seeds = {child for p in normal for child, kind in edges.get(p, []) if kind == "build"}
        build = closure(build_seeds, edges, {"normal", "build"})
        dev_seeds = {child for child, kind in edges.get(start, []) if kind == "dev"}
        dev = closure(dev_seeds, edges, {"normal", "build"})
        graph_rows.append({
            "workspace_root": root, "normal_resolved": references(normal),
            "build_reachable": references(build), "root_dev_reachable": references(dev),
        })
    # Keep only mapped component references; unresolved endpoints are counted,
    # never replaced with private resolver package IDs or guessed identities.
    mapped_edges = set()
    unmatched_edges = 0
    for parent, dependencies in edges.items():
        for child, kind in dependencies:
            if parent in id_to_component and child in id_to_component:
                mapped_edges.add((id_to_component[parent], id_to_component[child], kind))
            else:
                unmatched_edges += 1
    result["target_metadata"] = {
        "declared_target": target, "input_sha256": digest(metadata_bytes),
        "package_count": len(ids), "resolved_node_count": len(resolved),
        "unmatched_metadata_package_count": len(ids.keys() - id_to_component.keys()),
        "ambiguous_metadata_package_count": len(ambiguous), "unknown_dependency_kind_count": unknown_edges,
        "resolved_inventory": references(resolved), "root_graphs": graph_rows,
        "dependency_edges": [{"from": p, "to": c, "kind": k} for p, c, k in sorted(mapped_edges)],
        "unmapped_dependency_edge_count": unmatched_edges,
        "dependency_targets_missing_from_resolver_count": len({child for deps in edges.values() for child, _ in deps} - resolved),
        "limitations": "Target filtering and capture commit are caller declarations; normal graph includes proc macros and is not linked-runtime evidence. Groups may overlap.",
    }
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, required=True, help="clean exact Git checkout")
    parser.add_argument("--metadata", type=Path, help="saved target-filtered Cargo metadata JSON")
    parser.add_argument("--target", help="declared Rust target triple for saved metadata")
    parser.add_argument("--root", action="append", default=[], help="workspace package name; repeat")
    parser.add_argument("--capture-commit", help="commit used when capturing metadata/tree files")
    parser.add_argument("--tree-normal", type=Path, action="append", default=[])
    parser.add_argument("--tree-build-dev", type=Path, action="append", default=[])
    args = parser.parse_args(argv)
    try:
        commit, tree, lock = checkout(args.repo)
        if (args.tree_normal or args.tree_build_dev) and not args.metadata:
            raise ValueError("Tree receipts need matching target metadata for context")
        if args.metadata:
            if args.capture_commit != commit:
                raise ValueError("Capture commit must match the inventory checkout")
        receipts = [{"kind": kind, "sha256": digest(p.read_bytes())}
                    for kind, paths in (("normal", args.tree_normal), ("build_dev", args.tree_build_dev))
                    for p in paths]
        result = inventory(lock, commit, tree,
                           args.metadata.read_bytes() if args.metadata else None,
                           args.target, args.root, receipts)
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        # Do not echo input paths, URLs, malformed metadata, or exception bodies.
        print("Inventory failed: verify clean exact checkout and valid matching offline inputs.", file=sys.stderr)
        return 2
    print(json.dumps(result, ensure_ascii=True, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
