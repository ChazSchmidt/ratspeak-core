#!/usr/bin/env python3
"""Fail a breaking wire-contract change that keeps the API version.

Compares `api/wire-contract.json` with the copy at a base commit. Additions
(new commands and events, new optional arguments, new reply and event fields,
new argument values) keep the API version; anything an existing app could trip
over needs a higher one. Unclear changes count as breaking. From 1.0 a host
serves the previous minor's apps (N-1), so within a major only additions pass,
whatever the minor; a break needs the next major.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
SNAPSHOT = "api/wire-contract.json"
# Keywords that describe a schema without constraining the wire.
NOTES = {"description", "title", "examples", "default", "$comment"}


def fail(message: str) -> None:
    print(f"wire contract: {message}", file=sys.stderr)
    raise SystemExit(1)


def load_base(commit: str) -> dict[str, Any] | None:
    result = subprocess.run(
        ["git", "show", f"{commit}:{SNAPSHOT}"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    return json.loads(result.stdout) if result.returncode == 0 else None


def version(contract: dict[str, Any]) -> tuple[int, ...]:
    return tuple(int(part) for part in contract["api_version"].split("."))


def allows_breaks(old: tuple[int, ...], new: tuple[int, ...]) -> bool:
    """0.x promised nothing, so any bump allows a break; from 1.0 only a major does."""
    if old[0] == 0:
        return new > old
    return new[0] > old[0]


class Compare:
    """Walks two contracts; `mode` is "in" for what the host reads and
    "out" for what it sends."""

    def __init__(self, old: dict[str, Any], new: dict[str, Any]) -> None:
        self.old, self.new = old, new
        self.breaks: list[str] = []
        self.seen: set[tuple[str, str, str]] = set()

    def resolve(self, document: dict[str, Any], schema: Any) -> Any:
        while isinstance(schema, dict) and "$ref" in schema:
            ref = schema["$ref"]
            if not ref.startswith("#/"):
                return schema
            target: Any = document
            for part in ref[2:].split("/"):
                target = target[part]
            schema = target
        return schema

    def broke(self, path: str, why: str) -> None:
        self.breaks.append(f"{path}: {why}")

    def schema(self, old: Any, new: Any, mode: str, path: str) -> None:
        if isinstance(old, dict) and isinstance(new, dict) and "$ref" in old and "$ref" in new:
            key = (old["$ref"], new["$ref"], mode)
            if key in self.seen:
                return
            self.seen.add(key)
        old, new = self.resolve(self.old, old), self.resolve(self.new, new)
        # Equal text is equal shape only when no reference points elsewhere.
        if old == new and "$ref" not in canonical(old):
            return
        if not isinstance(old, dict) or not isinstance(new, dict):
            if old != new:
                self.broke(path, "changed")
            return
        old_types, new_types = types(old), types(new)
        if old_types and new_types and old_types != new_types:
            added, removed = new_types - old_types, old_types - new_types
            # Apps tolerate fewer shapes they send, or fewer the host sends.
            if (mode == "in" and removed) or (mode == "out" and added):
                self.broke(path, f"type {sorted(old_types)} became {sorted(new_types)}")
                return
        if "enum" in old or "enum" in new:
            self.values(old.get("enum"), new.get("enum"), mode, path)
        if "const" in old or "const" in new:
            if old.get("const") != new.get("const"):
                self.broke(path, "constant changed")
        for key in ("anyOf", "oneOf", "allOf"):
            if key in old or key in new:
                self.variants(old.get(key), new.get(key), mode, f"{path}.{key}")
        if "properties" in old or "properties" in new:
            self.objects(old, new, mode, path)
        if "items" in old or "items" in new:
            self.schema(old.get("items"), new.get("items"), mode, f"{path}[]")
        if "additionalProperties" in old or "additionalProperties" in new:
            self.extra(old.get("additionalProperties"), new.get("additionalProperties"), mode, path)
        known = {"type", "enum", "const", "anyOf", "oneOf", "allOf", "properties",
                 "required", "items", "additionalProperties", "$ref"} | NOTES
        for key in sorted((set(old) | set(new)) - known):
            if old.get(key) != new.get(key):
                self.broke(path, f"{key} changed")

    def values(self, old: Any, new: Any, mode: str, path: str) -> None:
        if old is None or new is None:
            self.broke(path, "enumeration added or removed")
            return
        added = [value for value in new if value not in old]
        removed = [value for value in old if value not in new]
        if mode == "in" and removed:
            self.broke(path, f"no longer accepts {removed}")
        if mode == "out" and added:
            self.broke(path, f"may now send {added}, which existing apps reject")

    def variants(self, old: Any, new: Any, mode: str, path: str) -> None:
        old, new = old or [], new or []
        # Same count: variants pair up in declaration order (`Option<T>` is
        # `[T, null]`), so changes inside them follow the usual rules.
        if len(old) == len(new):
            for index, (before, after) in enumerate(zip(old, new)):
                self.schema(before, after, mode, f"{path}[{index}]")
            return
        old_set = {canonical(self.expand(self.old, item)) for item in old}
        new_set = {canonical(self.expand(self.new, item)) for item in new}
        if mode == "in" and old_set - new_set:
            self.broke(path, "a variant apps send was changed or removed")
        if mode == "out" and new_set - old_set:
            self.broke(path, "a variant the host sends was changed or added")

    def objects(self, old: dict[str, Any], new: dict[str, Any], mode: str, path: str) -> None:
        old_props, new_props = old.get("properties", {}), new.get("properties", {})
        old_required, new_required = set(old.get("required", [])), set(new.get("required", []))
        for name in sorted(set(old_props) | set(new_props)):
            where = f"{path}.{name}"
            if name not in new_props:
                self.broke(where, "removed")
            elif name not in old_props:
                if mode == "in" and name in new_required:
                    self.broke(where, "new required argument")
                if mode == "out" and old.get("additionalProperties") is False:
                    self.broke(where, "new field where existing apps reject unknown ones")
            else:
                if mode == "in" and name in new_required and name not in old_required:
                    self.broke(where, "now required")
                if mode == "out" and name in old_required and name not in new_required:
                    self.broke(where, "no longer always sent")
                self.schema(old_props[name], new_props[name], mode, where)

    def extra(self, old: Any, new: Any, mode: str, path: str) -> None:
        if isinstance(old, dict) and isinstance(new, dict):
            self.schema(old, new, mode, f"{path}{{*}}")
        elif mode == "in" and new is False and old is not False:
            self.broke(path, "now rejects unknown fields")

    def expand(self, document: dict[str, Any], schema: Any, depth: int = 0) -> Any:
        """A schema with references inlined, to compare variants by shape."""
        schema = self.resolve(document, schema)
        if depth > 16:
            return schema
        if isinstance(schema, dict):
            return {key: self.expand(document, value, depth + 1)
                    for key, value in schema.items() if key not in NOTES}
        if isinstance(schema, list):
            return [self.expand(document, value, depth + 1) for value in schema]
        return schema


def types(schema: dict[str, Any]) -> set[str]:
    value = schema.get("type")
    if value is None:
        return set()
    return {value} if isinstance(value, str) else set(value)


def canonical(value: Any) -> str:
    return json.dumps(value, sort_keys=True)


def breaking_changes(old: dict[str, Any], new: dict[str, Any]) -> list[str]:
    compare = Compare(old, new)
    for name, before in sorted(old["commands"].items()):
        after = new["commands"].get(name)
        if after is None:
            compare.broke(f"command {name}", "removed")
            continue
        compare.schema(before["args"], after["args"], "in", f"command {name} args")
        if before["reply"] == "bytes" or after["reply"] == "bytes":
            if before["reply"] != after["reply"]:
                compare.broke(f"command {name} reply", "bytes and JSON swapped")
        else:
            compare.schema(before["reply"], after["reply"], "out", f"command {name} reply")
    for name, before in sorted(old["events"].items()):
        after = new["events"].get(name)
        if after is None:
            compare.broke(f"event {name}", "removed")
            continue
        compare.schema(before, after, "out", f"event {name}")
    return compare.breaks


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", help="commit holding the previous snapshot")
    parser.add_argument("--old", type=Path, help="previous snapshot file, instead of --base")
    parser.add_argument("--new", type=Path, default=ROOT / SNAPSHOT)
    args = parser.parse_args()
    if not args.base and not args.old:
        parser.error("give --base or --old")
    old = json.loads(args.old.read_text()) if args.old else load_base(args.base)
    new = json.loads(args.new.read_text())
    if old is None:
        print("wire contract: no snapshot at the base; nothing to compare")
        return
    if version(new) < version(old):
        fail(f"API version went back from {old['api_version']} to {new['api_version']}")
    if not allows_breaks(version(old), version(new)) and version(new) > version(old):
        print(f"wire contract: API {old['api_version']} -> {new['api_version']}; additions only (N-1)")
    elif version(new) > version(old):
        print(f"wire contract: API {old['api_version']} -> {new['api_version']}; any change is allowed")
        return
    breaks = breaking_changes(old, new)
    if breaks:
        for line in breaks:
            print(f"  {line}", file=sys.stderr)
        fail(f"{len(breaks)} breaking change(s) at API {new['api_version']}; bump API_VERSION in ratspeak-api")
    print(f"wire contract: compatible with API {new['api_version']}")


if __name__ == "__main__":
    main()
