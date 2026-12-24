import json
import subprocess
import tempfile
import unittest
from pathlib import Path

import release_inventory as inv

COMMIT = "1" * 40
TREE = "2" * 40
CHECKSUM = "a" * 64
PRIVATE_SOURCE = "registry+https://secret-user:secret-password@private.invalid/index"
LOCAL_ROOT = "path+file:///Users/private-person/my-project#desktop@0.1.0"
PUBLIC = "registry+https://github.com/rust-lang/crates.io-index"


def lock_record(name, source=None, checksum=None):
    lines = ["[[package]]", f'name = "{name}"', 'version = "0.1.0"']
    if source is not None:
        lines.append(f'source = "{source}"')
    if checksum is not None:
        lines.append(f'checksum = "{checksum}"')
    return "\n".join(lines)


def metadata_package(name, package_id, source=None, license=None, license_file=None):
    return {"name": name, "version": "0.1.0", "id": package_id, "source": source,
            "license": license, "license_file": license_file,
            "manifest_path": "/Users/private-person/other/private/Cargo.toml"}


def edge(package_id, kind=None):
    return {"pkg": package_id, "dep_kinds": [{"kind": kind, "target": None}]}


def fixture():
    entries = [lock_record("desktop"), lock_record("cli"), lock_record("common", PUBLIC, CHECKSUM),
               lock_record("builder", PUBLIC, CHECKSUM), lock_record("devtest", PUBLIC, CHECKSUM),
               lock_record("private", PRIVATE_SOURCE, CHECKSUM), lock_record("unseen", PUBLIC, CHECKSUM)]
    lock = ("version = 4\n" + "\n".join(entries)).encode()
    packages = [metadata_package("desktop", LOCAL_ROOT), metadata_package("cli", "cli-id"),
                metadata_package("common", "common-id", PUBLIC, "MIT OR Apache-2.0"),
                metadata_package("builder", "builder-id", PUBLIC, license_file="/secret/private/LICENSE"),
                metadata_package("devtest", "dev-id", PUBLIC, "MIT/Apache-2.0"),
                metadata_package("private", "private-id", PRIVATE_SOURCE, "https://secret-password@private.invalid/")]
    nodes = [
        {"id": LOCAL_ROOT, "deps": [edge("common-id"), edge("builder-id", "build"), edge("dev-id", "dev")]},
        {"id": "cli-id", "deps": [edge("common-id")]},
        {"id": "common-id", "deps": [edge("private-id")]},
        {"id": "builder-id", "deps": [edge("common-id")]},
        {"id": "dev-id", "deps": [edge("common-id")]},
        {"id": "private-id", "deps": []},
    ]
    meta = {"packages": packages, "workspace_members": [LOCAL_ROOT, "cli-id"], "resolve": {"nodes": nodes}}
    return lock, meta


class InventoryTests(unittest.TestCase):
    def test_lock_only(self):
        lock, _ = fixture()
        result = inv.inventory(lock, COMMIT, TREE)
        self.assertEqual(result["tracked_lock_sha256"], inv.digest(lock))
        self.assertEqual(result["source_tree"], TREE)
        self.assertEqual(result["lock_package_count"], 7)
        self.assertIsNone(result["target_metadata"])
        self.assertTrue(all(c["license_state"] == "metadata_unavailable" for c in result["lock_components"]))
        self.assertNotIn("secret-password", json.dumps(result))

    def test_target_graph_and_redaction(self):
        lock, meta = fixture()
        result = inv.inventory(lock, COMMIT, TREE, json.dumps(meta).encode(), "x86_64-pc-windows-msvc", ["desktop", "cli"])
        components = {c["name"]: c for c in result["lock_components"]}
        self.assertEqual(components["common"]["declared_license_expression"], "MIT OR Apache-2.0")
        self.assertEqual(components["common"]["lock_checksum_sha256"], CHECKSUM)
        self.assertEqual(components["devtest"]["declared_license_expression"], "MIT/Apache-2.0")
        self.assertEqual(components["private"]["source_category"], "other_registry_redacted")
        self.assertEqual(components["private"]["license_state"], "unexpected_declaration_redacted")
        self.assertIsNone(components["private"]["public_source"])
        self.assertTrue(components["builder"]["license_file_declared"])
        self.assertEqual(components["builder"]["license_state"], "declaration_missing")
        self.assertEqual(components["unseen"]["license_state"], "not_in_supplied_target_metadata")
        graph = result["target_metadata"]["root_graphs"]
        names = {c["id"]: c["name"] for c in components.values()}
        as_names = lambda group: {names[p] for p in group["component_ids"]}
        self.assertEqual(as_names(graph[0]["normal_resolved"]), {"desktop", "common", "private"})
        self.assertEqual(as_names(graph[0]["build_reachable"]), {"builder", "common", "private"})
        self.assertEqual(as_names(graph[0]["root_dev_reachable"]), {"devtest", "common", "private"})
        self.assertEqual(as_names(graph[1]["normal_resolved"]), {"cli", "common", "private"})
        self.assertEqual(as_names(graph[1]["build_reachable"]), set())
        edges = result["target_metadata"]["dependency_edges"]
        self.assertIn({"from": components["desktop"]["id"], "to": components["builder"]["id"], "kind": "build"}, edges)
        self.assertIn({"from": components["desktop"]["id"], "to": components["devtest"]["id"], "kind": "dev"}, edges)
        self.assertEqual(result["target_metadata"]["unmapped_dependency_edge_count"], 0)
        encoded = json.dumps(result)
        for private in ("private-person", "secret-password", "secret-user", "private.invalid", "/secret/private", "common-id", LOCAL_ROOT):
            self.assertNotIn(private, encoded)

    def test_ambiguous_unmatched_and_unknown_edges(self):
        lock, meta = fixture()
        meta["packages"].append(metadata_package("common", "common-other", PUBLIC, "Apache-2.0"))
        meta["resolve"]["nodes"][0]["deps"].append(edge("missing-id", "future-kind"))
        result = inv.inventory(lock, COMMIT, TREE, json.dumps(meta).encode(), "aarch64-apple-darwin", ["desktop"])
        target = result["target_metadata"]
        self.assertEqual(target["ambiguous_metadata_package_count"], 2)
        self.assertEqual(target["unknown_dependency_kind_count"], 1)
        self.assertEqual(target["root_graphs"][0]["normal_resolved"]["unmatched_or_ambiguous_count"], 1)
        common = next(c for c in result["lock_components"] if c["name"] == "common")
        self.assertEqual(common["license_state"], "ambiguous_metadata_identity")
        self.assertIsNone(common["declared_license_expression"])

    def test_incomplete_graph_rejected(self):
        lock, meta = fixture()
        del meta["resolve"]["nodes"][0]["deps"]
        with self.assertRaises(ValueError):
            inv.inventory(lock, COMMIT, TREE, json.dumps(meta).encode(), "aarch64-apple-darwin", ["desktop"])

    def test_invalid_root_and_duplicate_package_rejected(self):
        lock, meta = fixture()
        with self.assertRaises(ValueError):
            inv.inventory(lock, COMMIT, TREE, json.dumps(meta).encode(), "aarch64-apple-darwin", ["other"])
        with self.assertRaises(ValueError):
            inv.inventory(lock + b"\n" + lock_record("cli").encode(), COMMIT, TREE)

    def test_tracked_git_blob_and_dirty_checkout(self):
        lock, _ = fixture()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            def git(*args):
                return subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True).stdout
            git("init", "-q", "--template=")
            git("config", "core.autocrlf", "false")
            (root / "Cargo.lock").write_bytes(lock)
            git("add", "Cargo.lock")
            git("-c", "user.name=Inventory Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "Synthetic lock fixture")
            commit, tree, actual = inv.checkout(root)
            self.assertEqual(actual, lock)
            self.assertEqual(commit, git("rev-parse", "HEAD").decode().strip())
            self.assertEqual(tree, git("rev-parse", "HEAD^{tree}").decode().strip())
            (root / "Cargo.lock").write_bytes(lock + b"\n")
            with self.assertRaises(ValueError):
                inv.checkout(root)


if __name__ == "__main__":
    unittest.main()
